// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The window switcher surface (Mission Control key, F3), recreated from desktop-menus' `window_switcher.py`
//! (`neodesk.switcher.window`).
//!
//! A full-screen frosted rose gold layer with three views (the toggle in the header, or Ctrl+1/2/3; the last one
//! used is remembered):
//!
//!   Grid     every window as a card; the column count is whichever gives the biggest thumbnails that fit.
//!   List     one row per window: small thumbnail, app, title, workspace.
//!   Gallery  a large preview of the selected window over a filmstrip of all of them.
//!
//! The view appears at once with each app's icon, and thumbnails fill in as they are captured (`grim -T` per window,
//! off the main loop: it only turns finished pictures into textures). Arrows or Tab move, typing filters, Enter or a
//! click switches to the window (in Gallery a filmstrip click selects, a click on the preview switches), Esc / a
//! click on the background / F3 again closes it. The window you were on before starts selected, so F3 then Enter
//! switches back.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::compositor::neodesk::{Event as CompEvent, NeoDeskComp, WindowSwitching};
use neodesk_core::compositor::{Backend, CompositorError, Monitor, MonitorConfig, Window};
use neodesk_services::capture;
use neodesk_services::compositor::{self as services_compositor, hyprland_dir};
use neodesk_services::theming;

use super::model::{self, Area, Chrome, Entry, View};
use super::thumb::ThumbPicture;
use crate::apps::Apps;
use crate::ui::overlay::{Overlay, leave_for_switching, stay_on_switching};
use crate::ui::pictures::{self, Pixels};
use crate::ui::{a11y, warmup};

const ALT: &str = "Alt";
const NAMESPACE: &str = "window-switcher"; // the layer's name, as desktop-menus called it
const ACCESSIBLE_NAME: &str = "Window switcher";
const TITLE: &str = "Windows";
const PLACEHOLDER: &str = "Type to filter windows";
const HINT: &str = "←→↑↓ move   ⏎ switch   esc close";
const VIEW_HINT: &str = "ctrl + 1 / 2 / 3";
const NO_WINDOWS: &str = "No open windows";
const NO_MATCH: &str = "No windows match";
const NO_LIST: &str = "Could not list the windows";
const SEARCH_WIDTH: i32 = 420;
const PROBE_W: i32 = 400; // the thumbnail inside the cards measured for their chrome
const PROBE_H: i32 = 250;
const ICON_MIN: i32 = 16; // the placeholder icon is half the thumbnail's height, within these
const ICON_MAX: i32 = 96;
const SMALL_LABEL_ICON: i32 = 20; // labels with an icon up to this size space their parts closer
const LABEL_SPACING_SMALL: i32 = 8;
const LABEL_SPACING_LARGE: i32 = 12;
const VIEW_BUTTON_SPACING: i32 = 6;
const HEADER_SPACING: i32 = 8;
const LIST_ROW_SPACING: i32 = 16;
/// Hyprland's events after which the windows, their titles, places or order may differ.
const WINDOW_EVENTS: [&str; 7] =
    ["openwindow", "closewindow", "movewindow", "windowtitle", "activewindow", "workspace", "monitor"];
/// How long `Alt+Tab` is held before the overlay shows, so that a quick one switches without a flash (as GNOME's).
const SWITCHING_DELAY: Duration = Duration::from_millis(150);
const FALLBACK_ICON: &str = "application-x-executable-symbolic";
const SCOPE: &str = "window.switcher";
const CSS: &str = "
window.switcher { background: rgba(13, 8, 9, 0.84); backdrop-filter: blur(24px); color: #2e3436; }
window.switcher .switcher-title { font-weight: bold; font-size: 14pt; color: #f0d4cf; }
window.switcher .switcher-hint { font-size: 9pt; color: rgba(224, 191, 184, 0.68); }

window.switcher .views button.pill { min-width: 34px; padding: 0 12px; }
window.switcher .views button.pill:not(:first-child) { border-top-left-radius: 0; border-bottom-left-radius: 0;
                                               border-left: none; }
window.switcher .views button.pill:not(:last-child) { border-top-right-radius: 0; border-bottom-right-radius: 0; }
window.switcher .views button.pill:checked image, window.switcher .views button.pill:checked label { color: #1a0f12; }
window.switcher .card { padding: 10px; border-radius: 18px;
        background: linear-gradient(170deg, rgba(56, 34, 40, 0.94) 0%, rgba(20, 12, 14, 0.96) 60%);
        border: 1px solid rgba(224, 191, 184, 0.24); }
window.switcher .card:hover { border-color: rgba(224, 191, 184, 0.48); }
window.switcher .card.selected { background: linear-gradient(170deg, rgba(130, 74, 84, 0.92) 0%,
                                                     rgba(43, 26, 30, 0.97) 70%);
                 border-color: #e0bfb8;
                 box-shadow: 0 0 0 2px rgba(183, 110, 121, 0.60), 0 0 22px rgba(183, 110, 121, 0.45); }
window.switcher .list-panel { padding: 10px; border-radius: 20px; border: 1px solid rgba(224, 191, 184, 0.30);
              background: linear-gradient(170deg, rgba(56, 34, 40, 0.95) 0%, rgba(13, 8, 9, 0.97) 100%); }
window.switcher .list-row { padding: 8px 12px; border-radius: 12px; border: 1px solid transparent; }
window.switcher .list-row:hover { background: rgba(224, 191, 184, 0.10); }
window.switcher .list-row.selected { background: rgba(183, 110, 121, 0.34); border-color: rgba(224, 191, 184, 0.40); }
window.switcher .strip-item { padding: 6px; border-radius: 12px; border: 1px solid rgba(224, 191, 184, 0.20);
              background: rgba(20, 12, 14, 0.94); }
window.switcher .strip-item:hover { border-color: rgba(224, 191, 184, 0.44); }
window.switcher .strip-item.selected { border-color: #e0bfb8; background: rgba(130, 74, 84, 0.90);
                       box-shadow: 0 0 0 2px rgba(183, 110, 121, 0.55), 0 0 16px rgba(183, 110, 121, 0.45); }
window.switcher .gallery-preview { padding: 12px; border-radius: 22px; border: 1px solid #e0bfb8;
                   background: linear-gradient(170deg, rgba(130, 74, 84, 0.90) 0%, rgba(43, 26, 30, 0.96) 70%);
                   box-shadow: 0 0 0 2px rgba(183, 110, 121, 0.45), 0 0 30px rgba(183, 110, 121, 0.40); }
window.switcher .thumb { background: rgba(0, 0, 0, 0.45); border-radius: 10px; }
window.switcher .thumb-placeholder { color: rgba(224, 191, 184, 0.35); }
window.switcher .app-name { font-weight: bold; color: #f0d4cf; }
window.switcher .win-title { color: rgba(224, 191, 184, 0.65); }
window.switcher .selected .win-title { color: rgba(255, 255, 255, 0.8); }
window.switcher .gallery-label .app-name { font-size: 13pt; }
window.switcher .badge { font-size: 8.5pt; font-weight: bold; color: #1a0f12; background: #b76e79; border-radius: 8px;
         padding: 1px 7px; }
window.switcher .badge.special { background: #e0bfb8; }
window.switcher .empty { color: rgba(224, 191, 184, 0.6); font-size: 12pt; }
window.switcher scrollbar { background: transparent; }
window.switcher scrollbar slider { background: rgba(224, 191, 184, 0.35); border-radius: 4px; min-width: 6px;
                           min-height: 6px; }
";

/// How a view labels a window: the icon's size, the space above, and an extra style class.
#[derive(Clone, Copy)]
struct LabelStyle {
    icon_size: i32,
    margin_top: i32,
    css_class: Option<&'static str>,
}

const CARD_LABEL: LabelStyle = LabelStyle { icon_size: SMALL_LABEL_ICON, margin_top: 8, css_class: None };
const LIST_LABEL: LabelStyle = LabelStyle { icon_size: 28, margin_top: 0, css_class: None };
const PREVIEW_LABEL: LabelStyle = LabelStyle { icon_size: 32, margin_top: 12, css_class: Some("gallery-label") };

fn view_label(view: View) -> (&'static str, &'static str) {
    match view {
        View::Grid => ("view-grid-symbolic", "Grid"),
        View::List => ("view-list-symbolic", "List"),
        View::Gallery => ("view-paged-symbolic", "Gallery"),
    }
}

/// Active compositor backend for this session: native [`NeoDeskComp`] when running under `neodesk-comp`,
/// falling back to [`Hyprland`]'s request socket for legacy Hyprland sessions.
pub enum SessionBackend {
    /// Native pure-Rust `neodesk-comp` IPC backend.
    NeoDesk(NeoDeskComp),
    /// Legacy Hyprland Unix socket backend.
    Hyprland(Hyprland),
}

impl Backend for SessionBackend {
    fn monitors(&self) -> Result<Vec<Monitor>, CompositorError> {
        match self {
            Self::NeoDesk(c) => c.monitors(),
            Self::Hyprland(h) => h.monitors(),
        }
    }

    fn exit_session(&self) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.exit_session(),
            Self::Hyprland(h) => h.exit_session(),
        }
    }

    fn windows(&self) -> Result<Vec<Window>, CompositorError> {
        match self {
            Self::NeoDesk(c) => c.windows(),
            Self::Hyprland(h) => h.windows(),
        }
    }

    fn focus_window(&self, window: &Window) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.focus_window(window),
            Self::Hyprland(h) => h.focus_window(window),
        }
    }

    fn swap_window(&self, window: &Window) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.swap_window(window),
            Self::Hyprland(h) => h.swap_window(window),
        }
    }

    fn minimise_window(&self, window: &Window) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.minimise_window(window),
            Self::Hyprland(h) => h.minimise_window(window),
        }
    }

    fn restore_window(&self, window: &Window) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.restore_window(window),
            Self::Hyprland(h) => h.restore_window(window),
        }
    }

    fn close_window(&self, window: &Window) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.close_window(window),
            Self::Hyprland(h) => h.close_window(window),
        }
    }

    fn switch_workspace(&self, workspace: &str) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.switch_workspace(workspace),
            Self::Hyprland(h) => h.switch_workspace(workspace),
        }
    }

    fn switch_workspace_on(&self, workspace: &str, monitor: Option<&str>) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.switch_workspace_on(workspace, monitor),
            Self::Hyprland(h) => h.switch_workspace_on(workspace, monitor),
        }
    }

    fn move_window_to_workspace(&self, window: &Window, workspace: &str) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.move_window_to_workspace(window, workspace),
            Self::Hyprland(h) => h.move_window_to_workspace(window, workspace),
        }
    }

    fn supports_configure_monitor(&self) -> bool {
        match self {
            Self::NeoDesk(c) => c.supports_configure_monitor(),
            Self::Hyprland(h) => h.supports_configure_monitor(),
        }
    }

    fn configure_monitor(&self, config: &MonitorConfig) -> Result<(), CompositorError> {
        match self {
            Self::NeoDesk(c) => c.configure_monitor(config),
            Self::Hyprland(h) => h.configure_monitor(config),
        }
    }
}

/// The compositor the shell, dock, switcher, and overview talk to: native `neodesk-comp` IPC first,
/// falling back to Hyprland's request socket in legacy sessions.
#[must_use]
pub fn compositor() -> SessionBackend {
    if let Some(comp) = NeoDeskComp::from_env() {
        return SessionBackend::NeoDesk(comp);
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let folder = hyprland_dir(runtime.as_deref(), signature.as_deref());
    SessionBackend::Hyprland(Hyprland::new(Box::new(move |args: &[String]| {
        let Some(folder) = &folder else { return Err(CompositorError("Hyprland is not running".to_owned())) };
        let (flags, words): (Vec<&String>, Vec<&String>) = args.iter().partition(|a| a.starts_with('-'));
        let flags: String = flags.iter().map(|f| f.trim_start_matches('-')).collect();
        let words: Vec<&str> = words.iter().map(|w| w.as_str()).collect();
        let command = if flags.is_empty() { words.join(" ") } else { format!("{flags}/{}", words.join(" ")) };
        services_compositor::Hyprland::new(folder.clone(), "")
            .request(&command)
            .map_err(|err| CompositorError(format!("Hyprland did not answer: {err}")))
    })))
}

/// The open switcher's screen, the area its views get and what their boxes add around a thumbnail.
#[derive(Clone, Copy)]
struct Geometry {
    screen_w: f64,
    scale: f64,
    area: Area,
    card: Chrome,
    preview: Chrome,
    strip: Chrome,
    row: Chrome,
    panel: Chrome,
}

/// Who goes through the windows while `Alt+Tab` is held.
#[derive(Debug, Default, PartialEq, Eq)]
enum Switching {
    /// Nobody: the overlay is closed, or was opened by itself.
    #[default]
    Nobody,
    /// The compositor, which has picked this window; the overlay shows it.
    Compositor(String),
    /// The overlay, from the first key or click on that only it knows what to do with, until it closes. Letting go of
    /// one of these keys switches.
    Overlay(Vec<String>),
}

/// Name of the modifier that a key is, as `Modifiers::tokens` has it.
fn modifier_name(key: gtk::gdk::Key) -> Option<&'static str> {
    use gtk::gdk::Key;
    match key {
        Key::Alt_L | Key::Alt_R | Key::Meta_L | Key::Meta_R => Some(ALT), // Meta: with Shift held
        Key::Control_L | Key::Control_R => Some("Ctrl"),
        Key::Super_L | Key::Super_R => Some("Super"),
        _ => None,
    }
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    /// Indices into `entries` of the windows the filter leaves.
    shown: Vec<usize>,
    /// Index into `entries`.
    selected: Option<usize>,
    view: Option<View>,
    preview_seconds: Option<f64>,
    problem: Option<String>,
    chosen: Option<Window>,
    swap_chosen: bool,
    columns: i64,
    geometry: Option<Geometry>,
    textures: HashMap<String, gtk::gdk::Texture>,
    pictures: HashMap<String, Vec<(gtk::Stack, ThumbPicture)>>,
    items: HashMap<String, gtk::Widget>,
    scrollers: Vec<gtk::ScrolledWindow>,
    preview_box: Option<gtk::Box>,
    preview_size: (i32, i32),
    generation: u64,
    preview_timer: Option<glib::SourceId>,
    /// Who goes through the windows while `Alt+Tab` is held.
    switching: Switching,
    /// Shows the overlay when `Alt+Tab` is held a moment.
    switching_timer: Option<glib::SourceId>,
    /// What the view in the window was built for (None: nothing built).
    built: Option<Built>,
}

struct Inner {
    overlay: Overlay,
    window: gtk::Window,
    compositor: Box<dyn Backend>,
    /// The one thread the captures run on, one after another. Each on a thread of its own (GIO's pool), every
    /// thread kept the memory of the full-size pictures it had decoded and scaled with its own allocator: 80 MB
    /// after the first opening at the owner's 2560 x 1600 (2026-11-22).
    capturer: Option<glib::ThreadPool>,
    /// The installed apps (shared, read off the main loop): a window's app name and icon.
    apps: Apps,
    state_dir: PathBuf,
    state: RefCell<State>,
    view_buttons: RefCell<Vec<(View, gtk::ToggleButton)>>,
    header: gtk::CenterBox,
    content: gtk::Box,
    search: gtk::SearchEntry,
    /// What the views' boxes and the header add around thumbnails: measured once (the theme recolours, it does
    /// not resize), again when the font settings change.
    chromes: RefCell<Option<Chromes>>,
    /// A window label's height, by what it shows and its style's icon size.
    label_heights: RefCell<HashMap<LabelKey, i32>>,
    /// Retained native compositor event subscription so `build_ahead` receives live window events.
    neodesk_comp: RefCell<Option<services_compositor::NeoDeskClient>>,
    /// Retained legacy Hyprland event subscription when running outside `neodesk-comp`.
    hyprland_events: RefCell<Option<services_compositor::Hyprland>>,
}

/// What a built view shows: the view, the windows (each label), the ones the filter leaves, the problem, and the
/// sizes. An opening that would build the same view keeps the one it has.
#[derive(Clone, PartialEq)]
struct Built {
    view: View,
    labels: Vec<(String, String, String, String, bool, Option<String>)>,
    shown: Vec<usize>,
    problem: Option<String>,
    columns_area: (u64, u64, u64),
}

/// A window label by what it shows (app, title, workspace, special) and its style's icon size.
type LabelKey = (String, String, String, bool, i32);

/// What [`Switcher::measure`] measures once: each box's chrome without its label, and the header's height.
#[derive(Clone, Copy)]
struct Chromes {
    card: Chrome,
    preview: Chrome,
    strip: Chrome,
    row: Chrome,
    panel: Chrome,
    header: f64,
}

/// Owns the switcher overlay; [`Switcher::toggle`] opens it (in a view, or as a timed preview) or closes it.
#[derive(Clone)]
pub struct Switcher {
    inner: Rc<Inner>,
}

fn css() -> &'static str {
    // The shared rules scoped to this window, then its own: made once per process and kept for its life (GTK keeps
    // the provider's text).
    Box::leak(format!("{}{CSS}", theming::css_scoped(SCOPE)).into_boxed_str())
}

impl Switcher {
    /// Build the surface (hidden); windows come from `compositor`, the remembered view lives in `state_dir`.
    #[must_use]
    pub fn new(display: &gtk::gdk::Display, compositor: Box<dyn Backend>, state_dir: PathBuf, apps: Apps) -> Self {
        theming::install(display, "switcher", css(), theming::ABOVE_APPLICATION); // the prototype's rose gold
        let capturer = glib::ThreadPool::exclusive(1).or_else(|_| glib::ThreadPool::shared(Some(1))).ok();
        let overlay = Overlay::new(NAMESPACE, ACCESSIBLE_NAME, false);
        overlay.set_close_on_focus_loss(false); // as the original: only Esc, a click, the key or a choice close it
        overlay.fill();
        let window = overlay.window().clone();
        stay_on_switching(&window);
        window.add_css_class("switcher");
        let search = gtk::SearchEntry::builder().placeholder_text(PLACEHOLDER).width_request(SEARCH_WIDTH).build();
        search.add_css_class("hit");
        a11y::name(&search, PLACEHOLDER, None);
        let content = gtk::Box::builder().vexpand(true).halign(gtk::Align::Fill).valign(gtk::Align::Fill).build();
        let (header, buttons) = Self::header(&search);
        #[allow(clippy::cast_possible_truncation)] // margins in logical pixels
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(model::HEADER_GAP as i32)
            .hexpand(true)
            .margin_top(model::TOP_MARGIN as i32)
            .margin_bottom(model::SIDE_MARGIN as i32)
            .margin_start(model::SIDE_MARGIN as i32)
            .margin_end(model::SIDE_MARGIN as i32)
            .build();
        body.append(&header);
        body.append(&content);
        overlay.set_child(&body);
        let switcher = Self {
            inner: Rc::new(Inner {
                overlay,
                window,
                compositor,
                apps,
                capturer,
                state_dir,
                state: RefCell::new(State { columns: 1, ..State::default() }),
                view_buttons: RefCell::new(buttons),
                header,
                content,
                search,
                chromes: RefCell::new(None),
                label_heights: RefCell::new(HashMap::new()),
                neodesk_comp: RefCell::new(None),
                hyprland_events: RefCell::new(None),
            }),
        };
        switcher.connect();
        switcher
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    fn header(search: &gtk::SearchEntry) -> (gtk::CenterBox, Vec<(View, gtk::ToggleButton)>) {
        let title = gtk::Label::new(Some(TITLE));
        title.add_css_class("switcher-title");
        let toggle = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        toggle.add_css_class("views");
        let mut buttons: Vec<(View, gtk::ToggleButton)> = Vec::new();
        for (index, view) in model::VIEWS.into_iter().enumerate() {
            let (icon, label) = view_label(view);
            let inside = gtk::Box::new(gtk::Orientation::Horizontal, VIEW_BUTTON_SPACING);
            inside.append(&gtk::Image::from_icon_name(icon));
            inside.append(&gtk::Label::new(Some(label)));
            let button = gtk::ToggleButton::builder()
                .child(&inside)
                .tooltip_text(format!("{label} view (Ctrl+{})", index + 1))
                .focusable(false)
                .build();
            button.add_css_class("pill");
            button.add_css_class("hit");
            if let Some((_, first)) = buttons.first() {
                button.set_group(Some(first));
            }
            toggle.append(&button);
            buttons.push((view, button));
        }
        let hint = gtk::Label::new(Some(HINT));
        hint.add_css_class("switcher-hint");
        let middle = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(HEADER_SPACING)
            .halign(gtk::Align::Center)
            .build();
        middle.append(&title);
        middle.append(search);
        middle.append(&hint);
        // A CenterBox keeps the title and search box centred on the screen whatever sits beside them; the view
        // toggle goes at the top right, level with the title and in line with the view's right edge.
        let view_hint = gtk::Label::builder().label(VIEW_HINT).halign(gtk::Align::Center).build();
        view_hint.add_css_class("switcher-hint");
        let views = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(HEADER_SPACING)
            .valign(gtk::Align::Start)
            .build();
        views.append(&toggle);
        views.append(&view_hint);
        let header = gtk::CenterBox::builder().hexpand(true).build();
        header.set_center_widget(Some(&middle));
        header.set_end_widget(Some(&views));
        (header, buttons)
    }

    fn connect(&self) {
        let inner = &self.inner;
        let weak = Rc::downgrade(inner);
        inner.overlay.set_on_closed(move || Self::with(&weak, Self::closed));
        let weak = Rc::downgrade(inner);
        let window = inner.window.clone();
        inner.overlay.set_outside(move |x, y| weak.upgrade().is_some_and(|_| on_background(&window, x, y)));
        let weak = Rc::downgrade(inner);
        inner.search.connect_search_changed(move |_| Self::with(&weak, Self::filter_changed));
        let weak = Rc::downgrade(inner);
        inner.search.connect_activate(move |_| Self::with(&weak, Self::activate));
        inner.search.set_key_capture_widget(Some(&inner.window));
        for (view, button) in inner.view_buttons.borrow().iter() {
            let (weak, view) = (Rc::downgrade(inner), *view);
            button.connect_toggled(move |button| {
                if button.is_active() {
                    Self::with(&weak, |switcher| switcher.set_view(view));
                }
            });
        }
        let press = gtk::GestureClick::builder().propagation_phase(gtk::PropagationPhase::Capture).button(0).build();
        let weak = Rc::downgrade(inner);
        press.connect_pressed(move |_, _, _, _| {
            Self::with(&weak, |switcher| {
                switcher.take_over();
            });
        });
        inner.window.add_controller(press);
        let settings = gtk::Settings::for_display(&WidgetExt::display(&inner.window));
        for property in ["gtk-font-name", "gtk-xft-dpi"] {
            let weak = Rc::downgrade(inner);
            settings.connect_notify_local(Some(property), move |_, _| Self::with(&weak, Self::remeasure));
        }
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(inner);
        keys.connect_key_pressed(move |_, keyval, _code, state| {
            let mut handled = false;
            Self::with(&weak, |switcher| handled = switcher.take_over() && switcher.key(keyval, state));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        let weak_rel = Rc::downgrade(inner);
        keys.connect_key_released(move |_, keyval, _code, _state| {
            if let Some(modifier) = modifier_name(keyval) {
                Self::with(&weak_rel, |switcher| switcher.let_go_of(modifier));
            }
        });
        inner.window.add_controller(keys);
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Whether the switcher is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.overlay.is_open()
    }

    /// Open (in `view`, or the one used last) or close; returns whether it is now open.
    ///
    /// A preview (`preview_seconds`) shows without taking the keyboard and closes itself; it always opens, in place
    /// of one that is showing.
    #[must_use]
    pub fn toggle(&self, view: Option<View>, preview_seconds: Option<f64>) -> bool {
        if self.is_open() && !self.inner.overlay.is_open_on_other_target() {
            self.inner.overlay.close();
            if preview_seconds.is_none() {
                return false;
            }
        }
        self.open(view, preview_seconds);
        true
    }

    /// List the windows, show them at once (with their icons) and start capturing them.
    pub fn open(&self, view: Option<View>, preview_seconds: Option<f64>) {
        let inner = &self.inner;
        let (windows, problem) = match inner.compositor.windows() {
            Ok(windows) => (windows, None),
            Err(err) => {
                glib::g_warning!("neodesk-shell", "could not list the windows: {err}");
                (Vec::new(), Some(format!("{NO_LIST}: {err}")))
            }
        };
        crate::trace::mark("switcher: windows listed");
        let apps = self.inner.apps.current();
        crate::trace::mark("switcher: apps taken");
        let entries: Vec<Entry> = model::entries_of(&windows, &apps.by_window_class);
        let view = view.unwrap_or_else(|| self.saved_view());
        {
            let mut state = inner.state.borrow_mut();
            state.generation += 1;
            state.preview_seconds = preview_seconds;
            state.problem = problem;
            state.shown = (0..entries.len()).collect();
            state.selected = model::initial_selection(&entries);
            state.entries = entries;
            state.view = Some(view);
        }
        self.activate_button(view); // the group lets go of the others
        inner.search.set_text("");
        let monitor = self.monitor();
        crate::trace::mark("switcher: monitor read");
        let geometry = self.measure(monitor.as_ref());
        crate::trace::mark("switcher: measured");
        inner.state.borrow_mut().geometry = Some(geometry);
        {
            // the last pictures show at once; windows that have gone lose theirs
            let mut state = inner.state.borrow_mut();
            let open: std::collections::HashSet<String> =
                state.entries.iter().map(|e| e.window.address.clone()).collect();
            state.textures.retain(|address, _| open.contains(address));
        }
        {
            let mut state = inner.state.borrow_mut();
            if let Switching::Compositor(address) = &state.switching {
                let picked = state.entries.iter().position(|e| e.window.address == *address);
                state.selected = picked.or(state.selected);
            }
        }
        self.rebuild();
        crate::trace::mark("switcher: view built");
        inner.overlay.set_keyboard(if preview_seconds.is_some() {
            KeyboardMode::None
        } else {
            KeyboardMode::Exclusive
        });
        crate::trace::mark("switcher: keyboard set");
        inner.overlay.open();
        crate::trace::mark("switcher: presented");
        inner.search.grab_focus();
        self.capture_after_frame(); // fresh pictures once the view is on screen
        if let Some(seconds) = preview_seconds {
            let weak = Rc::downgrade(inner);
            let timer = glib::timeout_add_local_once(Duration::from_secs_f64(seconds), move || {
                Self::with(&weak, |switcher| {
                    switcher.inner.state.borrow_mut().preview_timer = None;
                    switcher.inner.overlay.close();
                });
            });
            inner.state.borrow_mut().preview_timer = Some(timer);
        }
    }

    fn activate_button(&self, view: View) {
        let button = self.inner.view_buttons.borrow().iter().find(|(v, _)| *v == view).map(|(_, b)| b.clone());
        if let Some(button) = button {
            button.set_active(true);
        }
    }

    /// Close; focus `chosen` once the switcher is gone.
    pub fn close(&self, chosen: Option<Window>) {
        self.close_with_action(chosen, false);
    }

    fn close_with_action(&self, chosen: Option<Window>, swap: bool) {
        if !self.is_open() {
            return; // a click that lands after it closed chooses nothing
        }
        {
            let mut state = self.inner.state.borrow_mut();
            state.chosen = chosen;
            state.swap_chosen = swap;
        }
        self.inner.overlay.close();
    }

    fn closed(&self) {
        let (chosen, swap) = {
            let mut state = self.inner.state.borrow_mut();
            state.switching = Switching::Nobody;
            state.generation += 1;
            if let Some(timer) = state.preview_timer.take() {
                timer.remove();
            }
            let swap = state.swap_chosen;
            state.swap_chosen = false;
            (state.chosen.take(), swap)
        };
        if let Some(window) = chosen {
            // The switcher must be gone by then: a surface on screen could get the keyboard back from the window.
            WidgetExt::display(self.window()).flush();
            let result = if swap {
                self.inner.compositor.swap_window(&window)
            } else {
                self.inner.compositor.focus_window(&window)
            };
            if let Err(err) = result {
                glib::g_warning!("neodesk-shell", "could not switch to the window {}: {err}", window.address);
            }
        }
    }

    fn saved_view(&self) -> View {
        model::saved_view(&self.inner.state_dir).unwrap_or_else(|err| {
            glib::g_warning!("neodesk-shell", "could not read the switcher's last view: {err}");
            View::Grid
        })
    }

    fn monitor(&self) -> Option<Monitor> {
        self.inner
            .compositor
            .focused_monitor()
            .map_err(|err| {
                glib::g_warning!(
                    "neodesk-shell",
                    "could not read the screen's size; the switcher assumes 1280x800: {err}"
                );
            })
            .ok()
    }

    // Measuring ------------------------------------------------------------------------------------------------

    /// `widget`'s natural size, measured inside the switcher's window (its style rules are scoped to it).
    fn natural(&self, widget: &impl IsA<gtk::Widget>, orientation: gtk::Orientation) -> i32 {
        self.inner.content.append(widget);
        let natural = widget.measure(orientation, -1).1;
        self.inner.content.remove(widget);
        natural
    }

    fn measure(&self, monitor: Option<&Monitor>) -> Geometry {
        let (screen_w, screen_h, scale) = model::screen_of(monitor);
        let chromes = self.chromes();
        let area = Area {
            width: screen_w - 2.0 * model::SIDE_MARGIN,
            height: screen_h - model::TOP_MARGIN - chromes.header - model::HEADER_GAP - model::SIDE_MARGIN,
            aspect: model::aspect_of(screen_w, screen_h),
        };
        let below = |chrome: Chrome, style: LabelStyle| (chrome.0, chrome.1 + f64::from(self.tallest_label(style)));
        Geometry {
            screen_w,
            scale,
            area,
            card: below(chromes.card, CARD_LABEL),
            preview: below(chromes.preview, PREVIEW_LABEL),
            strip: chromes.strip,
            row: chromes.row,
            panel: chromes.panel,
        }
    }

    fn chromes(&self) -> Chromes {
        if let Some(chromes) = *self.inner.chromes.borrow() {
            return chromes;
        }
        let (horizontal, vertical) = (gtk::Orientation::Horizontal, gtk::Orientation::Vertical);
        let chromes = Chromes {
            card: self.chrome("card", vertical),
            preview: self.chrome("gallery-preview", vertical),
            strip: self.chrome("strip-item", horizontal),
            row: self.chrome("list-row", horizontal),
            panel: self.chrome("list-panel", vertical),
            header: f64::from(self.inner.header.measure(vertical, -1).1),
        };
        self.inner.chromes.replace(Some(chromes));
        chromes
    }

    /// Forget the measurements (the font settings changed).
    fn remeasure(&self) {
        self.inner.chromes.replace(None);
        self.inner.label_heights.borrow_mut().clear();
    }

    /// The tallest label line among the open windows in `style` (a symbol from a fallback font is taller).
    fn tallest_label(&self, style: LabelStyle) -> i32 {
        let entries = self.inner.state.borrow().entries.clone();
        let mut tallest = 0;
        for entry in &entries {
            let key = (
                entry.app_name.clone(),
                entry.window.title.clone(),
                entry.workspace.clone(),
                entry.special,
                style.icon_size,
            );
            let known = self.inner.label_heights.borrow().get(&key).copied();
            let height = known.unwrap_or_else(|| {
                let height = self.natural(&self.label(entry, style), gtk::Orientation::Vertical);
                self.inner.label_heights.borrow_mut().insert(key, height);
                height
            });
            tallest = tallest.max(height);
        }
        tallest
    }

    /// (width, height) a `css_class` box adds around a thumbnail: its padding and border.
    fn chrome(&self, css_class: &str, orientation: gtk::Orientation) -> Chrome {
        let outer = gtk::Box::new(orientation, 0);
        outer.add_css_class(css_class);
        let thumb = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        thumb.add_css_class("thumb");
        thumb.append(&ThumbPicture::new(PROBE_W, PROBE_H));
        outer.append(&thumb);
        let extra_w = f64::from(self.natural(&outer, gtk::Orientation::Horizontal) - PROBE_W);
        let extra_h = f64::from(self.natural(&outer, gtk::Orientation::Vertical) - PROBE_H);
        (extra_w, extra_h)
    }

    /// Keep the view built for the windows as they are, from `neodesk-comp` (or Hyprland) events (coalesced; only
    /// while hidden), so an opening finds its labels measured and its view built and only selects and shows.
    pub fn follow_windows(&self) {
        if let Some(comp) =
            services_compositor::NeoDeskClient::of_session("the switcher reads the windows when it opens")
        {
            let weak = Rc::downgrade(&self.inner);
            comp.listen(Rc::new(move |event| match event {
                CompEvent::WindowOpened { .. }
                | CompEvent::WindowClosed { .. }
                | CompEvent::WorkspaceChanged { .. }
                | CompEvent::ActiveWindowChanged { .. } => Self::with(&weak, Self::build_ahead),
                CompEvent::WindowSwitching { address } => {
                    Self::with(&weak, |switcher| switcher.follow_switching(address.as_deref()));
                }
                _ => {}
            }));
            self.inner.neodesk_comp.replace(Some(comp));
            self.build_ahead();
            return;
        }
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
        let Some(folder) = hyprland_dir(runtime.as_deref(), signature.as_deref()) else { return };
        let hyprland = services_compositor::Hyprland::new(folder, "the switcher reads the windows when it opens");
        let weak = Rc::downgrade(&self.inner);
        hyprland.watch(Rc::new(move || Self::with(&weak, Self::build_ahead)), &WINDOW_EVENTS);
        self.inner.hyprland_events.replace(Some(hyprland));
        self.build_ahead();
    }

    /// `Alt+Tab` has picked the window `address` in the compositor (`None`: it is over). The overlay opens when the
    /// keys are held a moment, so that a quick `Alt+Tab` only switches.
    fn follow_switching(&self, address: Option<&str>) {
        if matches!(self.inner.state.borrow().switching, Switching::Overlay(_)) {
            return; // from before it took over
        }
        let Some(address) = address else {
            let timer = self.inner.state.borrow_mut().switching_timer.take();
            if let Some(timer) = timer {
                timer.remove();
            }
            let was = std::mem::take(&mut self.inner.state.borrow_mut().switching);
            if was != Switching::Nobody {
                self.close(None); // the compositor has switched, or was told to stay
            }
            return;
        };
        self.inner.state.borrow_mut().switching = Switching::Compositor(address.to_owned());
        leave_for_switching(); // the launcher, for example
        if self.is_open() {
            self.select_address(address);
        } else if self.inner.state.borrow().switching_timer.is_none() {
            let weak = Rc::downgrade(&self.inner);
            let timer = glib::timeout_add_local_once(SWITCHING_DELAY, move || {
                Self::with(&weak, |switcher| {
                    switcher.inner.state.borrow_mut().switching_timer = None;
                    let goes_on = switcher.compositor_switching().is_some_and(|s| !s.handed_over);
                    if goes_on && !switcher.is_open() {
                        switcher.open(None, None);
                    }
                });
            });
            self.inner.state.borrow_mut().switching_timer = Some(timer);
        }
    }

    /// A key or a click has come to the overlay. If the compositor has left the switching to it with that, go on from
    /// the window picked there. `false`: the compositor still does it, or it is over: the key is not for the overlay.
    fn take_over(&self) -> bool {
        if !matches!(self.inner.state.borrow().switching, Switching::Compositor(_)) {
            return true;
        }
        let Some(switching) = self.compositor_switching().filter(|s| s.handed_over) else { return false };
        self.inner.state.borrow_mut().switching = Switching::Overlay(switching.held);
        self.select_address(&switching.address);
        true
    }

    /// A modifier key was let go. If it was held to go through the windows, switch to the selected one, unless something
    /// is typed.
    fn let_go_of(&self, modifier: &str) {
        let taken_over = match &self.inner.state.borrow().switching {
            Switching::Overlay(held) if held.iter().any(|name| name == modifier) => true,
            Switching::Nobody if modifier == ALT => false,
            _ => return,
        };
        if self.is_open() && self.inner.search.text().is_empty() {
            self.activate();
        }
        if taken_over && self.is_open() {
            // The compositor keeps the keys pressed from now on back until it knows who they are for.
            let told = self.inner.neodesk_comp.borrow().as_ref().map(|comp| comp.backend().window_switcher_stays());
            if let Some(Err(err)) = told {
                glib::g_warning!("neodesk-shell", "could not say that the window switcher stays: {err}");
            }
        }
    }

    /// How far `Alt+Tab` is in the compositor (`None`: it is over).
    fn compositor_switching(&self) -> Option<WindowSwitching> {
        let answer = self.inner.neodesk_comp.borrow().as_ref()?.backend().window_switching();
        answer.unwrap_or_else(|err| {
            glib::g_warning!("neodesk-shell", "could not ask how far Alt+Tab is: {err}");
            None
        })
    }

    /// Build the view an opening would show now (it is hidden; nothing is shown).
    fn build_ahead(&self) {
        if self.is_open() {
            return;
        }
        let Ok(windows) = self.inner.compositor.windows() else { return };
        let apps = self.inner.apps.current();
        let entries: Vec<Entry> = model::entries_of(&windows, &apps.by_window_class);
        let view = self.saved_view();
        {
            let mut state = self.inner.state.borrow_mut();
            state.problem = None;
            state.shown = (0..entries.len()).collect();
            state.selected = model::initial_selection(&entries);
            state.entries = entries;
            state.view = Some(view);
        }
        let monitor = self.monitor();
        let geometry = self.measure(monitor.as_ref());
        self.inner.state.borrow_mut().geometry = Some(geometry);
        self.rebuild();
    }

    /// Make the first opening cost what a later one does (at idle after start; nothing is shown): measure the
    /// views' boxes, and draw each view offscreen (its CSS boxes, text, icons and a thumbnail) through the window's
    /// renderer, so the first frame's fonts, glyph and icon textures and pipelines are ready.
    pub fn prepare(&self) {
        if self.is_open() {
            return;
        }
        let inner = &self.inner;
        let window = Window {
            address: "0x0".to_owned(),
            stable_id: String::new(),
            wm_class: String::new(),
            initial_class: String::new(),
            title: "Window 0123456789".to_owned(),
            workspace: "1".to_owned(),
            blocked: false,
        };
        let entry = Entry {
            window,
            app_name: "Application".to_owned(),
            icon: None,
            workspace: "1".to_owned(),
            special: false,
            search: String::new(),
        };
        WidgetExt::realize(&inner.window); // its renderer, made now rather than in the first opening
        // A picture kept as the real ones are (on the GPU when the window draws with GL), so the views drawn ahead
        // prepare the same path the first opening takes.
        let pixels = Pixels {
            bytes: glib::Bytes::from_owned(vec![128_u8; 4 * 4 * 3]),
            width: 4,
            height: 4,
            stride: 4 * 3,
            format: gtk::gdk::MemoryFormat::R8g8b8,
        };
        let texture = pictures::texture(&inner.window, &pixels, true);
        {
            let mut state = inner.state.borrow_mut();
            state.entries = vec![entry.clone(), Entry { special: true, ..entry }];
            state.shown = vec![0, 1];
            state.selected = Some(0);
            state.textures.insert("0x0".to_owned(), texture);
        }
        let geometry = self.measure(None);
        inner.state.borrow_mut().geometry = Some(geometry);
        let (Some(renderer), Some(body)) = (inner.window.renderer(), inner.window.child()) else {
            self.follow_windows();
            return;
        };
        // In steps (crate::ui::warmup): an opening may come between any two, and then the rest do nothing.
        let weak = Rc::downgrade(inner);
        let wanted: Rc<dyn Fn() -> bool> =
            Rc::new(move || weak.upgrade().is_some_and(|inner| !inner.overlay.is_open()));
        let mut steps: Vec<warmup::Step> = Vec::new();
        for view in model::VIEWS {
            let (weak, building, laid_out) = (Rc::downgrade(inner), Rc::clone(&wanted), body.clone());
            steps.push(Box::new(move || {
                warmup::name(format!("the switcher's {} view built", view.name()));
                Self::with(&weak, |switcher| {
                    crate::trace::startup(&format!("warm-up: the switcher's {} view", view.name()));
                    if building() {
                        switcher.inner.state.borrow_mut().view = Some(view);
                        switcher.rebuild();
                        #[allow(clippy::cast_possible_truncation)] // the fallback screen in logical pixels
                        laid_out.allocate(model::FALLBACK_SCREEN.0 as i32, model::FALLBACK_SCREEN.1 as i32, -1, None);
                    }
                });
            }));
            steps.extend(crate::ui::rehearse::steps(&renderer, &body, &wanted, "a switcher view"));
        }
        let weak = Rc::downgrade(inner);
        steps.push(Box::new(move || {
            warmup::name("the switcher: views put away");
            Self::with(&weak, |switcher| {
                if wanted() {
                    switcher.clear_content();
                    *switcher.inner.state.borrow_mut() = State { columns: 1, ..State::default() };
                }
                switcher.follow_windows(); // from now on the view is built ahead
            });
        }));
        warmup::next(steps);
    }

    // Pieces shared by the views -------------------------------------------------------------------------------

    /// An app's icon at `size`, its picture loaded now (on GTK's loader thread): the views are built ahead, while
    /// the switcher is hidden, so the opening's frame finds it ready. Loading the windows' icons in that frame made
    /// the first opening's drawing take 69 ms on the owner's machine (later openings: 8 to 15 ms).
    fn icon(&self, entry: &Entry, size: i32) -> gtk::Image {
        let image = gtk::Image::builder().pixel_size(size).build();
        let theme = gtk::IconTheme::for_display(&WidgetExt::display(&self.inner.window));
        #[allow(clippy::cast_possible_truncation)] // a monitor's scale, rounded up to the icon scale GTK draws at
        let scale = self.inner.state.try_borrow().ok().and_then(|s| s.geometry).map_or(1, |g| g.scale.ceil() as i32);
        let (direction, preload) = (gtk::TextDirection::None, gtk::IconLookupFlags::PRELOAD);
        if let Some(icon) = &entry.icon {
            image.set_from_gicon(icon);
            let _ = theme.lookup_by_gicon(icon, size, scale, direction, preload);
        } else {
            image.set_icon_name(Some(FALLBACK_ICON));
            let _ = theme.lookup_icon(FALLBACK_ICON, &[], size, scale, direction, preload);
        }
        image
    }

    /// A thumbnail area: the app icon until the capture arrives, then the window.
    fn thumb(&self, entry: &Entry, width: i32, height: i32) -> gtk::Stack {
        let stack =
            gtk::Stack::builder().width_request(width).height_request(height).overflow(gtk::Overflow::Hidden).build();
        stack.add_css_class("thumb");
        let placeholder = self.icon(entry, (height / 2).clamp(ICON_MIN, ICON_MAX));
        placeholder.add_css_class("thumb-placeholder");
        stack.add_named(&placeholder, Some("icon"));
        let picture = ThumbPicture::new(width, height);
        stack.add_named(&picture, Some("shot"));
        let mut state = self.inner.state.borrow_mut();
        if let Some(texture) = state.textures.get(&entry.window.address) {
            picture.set_paintable(Some(texture));
            stack.set_visible_child_name("shot");
        }
        state.pictures.entry(entry.window.address.clone()).or_default().push((stack.clone(), picture));
        stack
    }

    fn label(&self, entry: &Entry, style: LabelStyle) -> gtk::Box {
        let text_label = |text: &str, class: &str| {
            let label = gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(1)
                .build();
            label.add_css_class(class);
            label
        };
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        text.append(&text_label(&entry.app_name, "app-name"));
        text.append(&text_label(&entry.window.title, "win-title"));
        let badge = gtk::Label::builder()
            .label(&entry.workspace)
            .valign(gtk::Align::Center)
            .tooltip_text(format!("Workspace {}", entry.workspace))
            .build();
        badge.add_css_class("badge");
        if entry.special {
            badge.add_css_class("special");
        }
        let spacing = if style.icon_size <= SMALL_LABEL_ICON { LABEL_SPACING_SMALL } else { LABEL_SPACING_LARGE };
        let row = gtk::Box::builder().spacing(spacing).margin_top(style.margin_top).build();
        if let Some(class) = style.css_class {
            row.add_css_class(class);
        }
        row.append(&self.icon(entry, style.icon_size));
        row.append(&text);
        row.append(&badge);
        row
    }

    fn clickable(&self, widget: &impl IsA<gtk::Widget>, on_click: impl Fn(&Self) + 'static) {
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.inner);
        click.connect_released(move |_, _, _, _| Self::with(&weak, &on_click));
        widget.add_controller(click);
        widget.add_css_class("hit");
    }

    /// A scrolled window that does not scroll ([`Self::allow_scrolling`] turns scrolling on only when the view
    /// really is bigger than the screen).
    fn scroller(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
        gtk::ScrolledWindow::builder()
            .child(child)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build()
    }

    /// Scroll `scroller` only if `outer` (the view as laid out, with nothing scrolled) does not fit.
    #[allow(clippy::cast_possible_truncation)] // a width in logical pixels
    fn allow_scrolling(&self, scroller: &gtk::ScrolledWindow, outer: &impl IsA<gtk::Widget>, horizontal: bool) {
        let area = self.geometry().area;
        if horizontal {
            if f64::from(outer.measure(gtk::Orientation::Horizontal, -1).1) > area.width {
                scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
                scroller.set_max_content_width(area.width as i32);
            }
        } else if f64::from(outer.measure(gtk::Orientation::Vertical, -1).1) > area.height {
            scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        }
    }

    fn geometry(&self) -> Geometry {
        self.inner.state.borrow().geometry.unwrap_or_else(|| unreachable!("the switcher is open"))
    }

    // Views ----------------------------------------------------------------------------------------------------

    fn clear_content(&self) {
        self.inner.state.borrow_mut().built = None;
        while let Some(child) = self.inner.content.first_child() {
            self.inner.content.remove(&child);
        }
        let mut state = self.inner.state.borrow_mut();
        state.pictures.clear();
        state.items.clear();
        state.scrollers.clear();
        state.preview_box = None;
    }

    /// What the view for the current state shows (None: no sizes yet).
    fn wanted(&self) -> Option<Built> {
        let state = self.inner.state.borrow();
        let geometry = state.geometry?;
        Some(Built {
            view: state.view.unwrap_or(View::Grid),
            labels: state
                .entries
                .iter()
                .map(|e| {
                    let icon = e.icon.as_ref().and_then(IconExt::to_string).map(|i| i.to_string());
                    (
                        e.window.address.clone(),
                        e.app_name.clone(),
                        e.window.title.clone(),
                        e.workspace.clone(),
                        e.special,
                        icon,
                    )
                })
                .collect(),
            shown: state.shown.clone(),
            problem: state.problem.clone(),
            columns_area: (geometry.area.width.to_bits(), geometry.area.height.to_bits(), geometry.screen_w.to_bits()),
        })
    }

    fn shown_entries(&self) -> Vec<Entry> {
        let state = self.inner.state.borrow();
        state.shown.iter().map(|i| state.entries[*i].clone()).collect()
    }

    fn view(&self) -> View {
        self.inner.state.borrow().view.unwrap_or(View::Grid)
    }

    /// Build the current view for the windows that match the filter.
    pub fn rebuild(&self) {
        let wanted = self.wanted();
        if wanted.is_some() && wanted == self.inner.state.borrow().built {
            self.show_selection(); // the same windows, view and sizes: the built view stays
            return;
        }
        self.clear_content();
        self.inner.state.borrow_mut().built = wanted;
        let (empty, text) = {
            let state = self.inner.state.borrow();
            let text = state
                .problem
                .clone()
                .unwrap_or_else(|| (if state.entries.is_empty() { NO_WINDOWS } else { NO_MATCH }).to_owned());
            (state.shown.is_empty(), text)
        };
        if empty {
            let label = gtk::Label::builder().label(&text).hexpand(true).vexpand(true).build();
            label.add_css_class("empty");
            self.inner.content.append(&label);
            return;
        }
        match self.view() {
            View::Grid => self.build_grid(),
            View::List => self.build_list(),
            View::Gallery => self.build_gallery(),
        }
        self.show_selection();
    }

    /// Name a window's card, row or strip item (a button: a click switches to it, or selects it in the strip) and
    /// keep it to mark the selection.
    fn register(&self, entry: &Entry, item: &(impl IsA<gtk::Widget> + IsA<gtk::Accessible>)) {
        a11y::name(item, &format!("{}, {}", entry.app_name, entry.window.title), None);
        self.inner.state.borrow_mut().items.insert(entry.window.address.clone(), item.clone().upcast());
    }

    #[allow(clippy::cast_possible_truncation)] // sizes in logical pixels
    fn build_grid(&self) {
        let geometry = self.geometry();
        let total = self.inner.state.borrow().entries.len();
        // Sized for all windows, not just the matching ones, so cards keep their size while you type.
        let (columns, thumb_w, thumb_h) =
            model::grid(total, geometry.area, geometry.card, geometry.screen_w * model::MAX_SCREEN_FRACTION);
        self.inner.state.borrow_mut().columns = columns;
        let rows = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(model::GAP as i32)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let shown = self.shown_entries();
        for line_entries in shown.chunks(usize::try_from(columns).unwrap_or(1)) {
            let line = gtk::Box::builder().spacing(model::GAP as i32).halign(gtk::Align::Center).build();
            for entry in line_entries {
                let card = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .accessible_role(gtk::AccessibleRole::Button)
                    .build();
                card.add_css_class("card");
                card.append(&self.thumb(entry, thumb_w as i32, thumb_h as i32));
                card.append(&self.label(entry, CARD_LABEL));
                let window = entry.window.clone();
                self.clickable(&card, move |switcher| switcher.close(Some(window.clone())));
                self.register(entry, &card);
                line.append(&card);
            }
            rows.append(&line);
        }
        let scroller = Self::scroller(&rows);
        scroller.set_hexpand(true);
        self.allow_scrolling(&scroller, &scroller, false);
        self.inner.state.borrow_mut().scrollers = vec![scroller.clone()];
        self.inner.content.append(&scroller);
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // sizes in logical pixels
    fn build_list(&self) {
        let geometry = self.geometry();
        let width = model::LIST_WIDTH.min(geometry.area.width);
        let total = self.inner.state.borrow().entries.len();
        // Sized for all windows, not just the matching ones, so rows keep their size while you type.
        let thumb_w = model::list_thumb(total, geometry.area, geometry.row, geometry.panel);
        let thumb_h = (thumb_w as f64 * geometry.area.aspect).floor() as i32;
        let rows = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(model::LIST_SPACING as i32)
            .width_request(width as i32)
            .build();
        for entry in self.shown_entries() {
            let row =
                gtk::Box::builder().spacing(LIST_ROW_SPACING).accessible_role(gtk::AccessibleRole::Button).build();
            row.add_css_class("list-row");
            row.append(&self.thumb(&entry, thumb_w as i32, thumb_h));
            let label = self.label(&entry, LIST_LABEL);
            label.set_hexpand(true);
            row.append(&label);
            let window = entry.window.clone();
            self.clickable(&row, move |switcher| switcher.close(Some(window.clone())));
            self.register(&entry, &row);
            rows.append(&row);
        }
        let scroller = Self::scroller(&rows);
        let panel = gtk::Box::builder().halign(gtk::Align::Center).valign(gtk::Align::Center).hexpand(true).build();
        panel.add_css_class("list-panel");
        panel.append(&scroller);
        self.allow_scrolling(&scroller, &panel, false);
        self.inner.state.borrow_mut().scrollers = vec![scroller];
        self.inner.content.append(&panel);
    }

    fn gallery_size(&self) -> (i64, i64, i64, i64) {
        let geometry = self.geometry();
        let total = self.inner.state.borrow().entries.len();
        // Sized for all windows, not just the matching ones, so the view keeps its size while you type.
        model::gallery(
            total,
            geometry.area,
            geometry.preview,
            geometry.strip,
            geometry.screen_w * model::GALLERY_MAX_FRACTION,
        )
    }

    #[allow(clippy::cast_possible_truncation)] // sizes in logical pixels
    fn build_gallery(&self) {
        let (preview_w, preview_h, strip_w, strip_h) = self.gallery_size();
        let preview = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .width_request(preview_w as i32)
            .halign(gtk::Align::Center)
            .build();
        preview.add_css_class("gallery-preview");
        {
            let mut state = self.inner.state.borrow_mut();
            state.preview_box = Some(preview.clone());
            state.preview_size = (preview_w as i32, preview_h as i32);
        }
        self.clickable(&preview, Self::activate);
        let strip = gtk::Box::builder().spacing(model::STRIP_SPACING as i32).halign(gtk::Align::Center).build();
        for entry in self.shown_entries() {
            let item = gtk::Box::builder()
                .tooltip_text(format!("{} · {}", entry.app_name, entry.window.title))
                .accessible_role(gtk::AccessibleRole::Button)
                .build();
            item.add_css_class("strip-item");
            item.append(&self.thumb(&entry, strip_w as i32, strip_h as i32));
            let address = entry.window.address.clone();
            self.clickable(&item, move |switcher| switcher.select_address(&address));
            self.register(&entry, &item);
            strip.append(&item);
        }
        let strip_scroller = Self::scroller(&strip);
        self.allow_scrolling(&strip_scroller, &strip_scroller, true);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(model::GAP as i32)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        column.append(&preview);
        column.append(&strip_scroller);
        self.inner.state.borrow_mut().scrollers = vec![strip_scroller];
        self.inner.content.append(&column);
        self.fill_preview();
    }

    /// Show the selected window in the gallery's large preview.
    fn fill_preview(&self) {
        let (preview, selected, size) = {
            let state = self.inner.state.borrow();
            let selected = state.selected.map(|i| state.entries[i].clone());
            (state.preview_box.clone(), selected, state.preview_size)
        };
        let (Some(preview), Some(selected)) = (preview, selected) else { return };
        if self.view() != View::Gallery {
            return;
        }
        while let Some(child) = preview.first_child() {
            preview.remove(&child);
        }
        // The old preview's picture leaves the registry; the strip's stay.
        for pictures in self.inner.state.borrow_mut().pictures.values_mut() {
            pictures.retain(|(stack, _)| stack.parent().is_some());
        }
        preview.append(&self.thumb(&selected, size.0, size.1));
        preview.append(&self.label(&selected, PREVIEW_LABEL));
    }

    // Selection ------------------------------------------------------------------------------------------------

    /// Mark the selected window in the view (and show it in the gallery's preview).
    pub fn show_selection(&self) {
        let (items, selected) = {
            let state = self.inner.state.borrow();
            (state.items.clone(), state.selected.map(|i| state.entries[i].window.address.clone()))
        };
        for (address, item) in &items {
            if selected.as_ref() == Some(address) {
                item.add_css_class("selected");
            } else {
                item.remove_css_class("selected");
            }
        }
        self.fill_preview();
        if let Some(item) = selected.and_then(|a| items.get(&a).cloned()) {
            let weak = Rc::downgrade(&self.inner);
            glib::idle_add_local_once(move || Self::with(&weak, |switcher| switcher.scroll_to(&item)));
        }
    }

    /// Scroll the view so the selected item is in sight.
    #[allow(clippy::cast_possible_truncation)] // bounds in logical pixels
    fn scroll_to(&self, item: &gtk::Widget) {
        let scrollers = self.inner.state.borrow().scrollers.clone();
        for scroller in scrollers {
            let Some(child) = scroller.child() else { continue };
            let Some(bounds) = item.compute_bounds(&child) else { continue };
            for (adjustment, start, size) in [
                (scroller.vadjustment(), f64::from(bounds.y()), f64::from(bounds.height())),
                (scroller.hadjustment(), f64::from(bounds.x()), f64::from(bounds.width())),
            ] {
                if start < adjustment.value() {
                    adjustment.set_value(start - model::GAP);
                } else if start + size > adjustment.value() + adjustment.page_size() {
                    adjustment.set_value(start + size - adjustment.page_size() + model::GAP);
                }
            }
        }
    }

    fn select_address(&self, address: &str) {
        let index = self.inner.state.borrow().entries.iter().position(|e| e.window.address == address);
        if index.is_some() {
            self.inner.state.borrow_mut().selected = index;
            self.show_selection();
        }
    }

    /// Move the selection by an arrow key's step.
    pub fn move_selection(&self, dx: i64, dy: i64) {
        let next = {
            let state = self.inner.state.borrow();
            if state.shown.is_empty() {
                return;
            }
            let index = state.selected.and_then(|s| state.shown.iter().position(|i| *i == s));
            let columns = (state.view == Some(View::Grid)).then_some(state.columns);
            state.shown[model::move_selection(index, state.shown.len(), (dx, dy), columns)]
        };
        self.inner.state.borrow_mut().selected = Some(next);
        self.show_selection();
    }

    /// Show only the windows matching the typed words.
    pub fn filter_changed(&self) {
        if !self.is_open() {
            return; // the text was cleared for the next opening, which builds its own view
        }
        {
            let mut state = self.inner.state.borrow_mut();
            state.shown = model::matching(&state.entries, &self.inner.search.text());
            if !state.selected.is_some_and(|s| state.shown.contains(&s)) {
                state.selected = state.shown.first().copied();
            }
        }
        self.rebuild();
    }

    /// Switch to `view` (remembered for next time, except in a preview).
    pub fn set_view(&self, view: View) {
        if Some(view) == self.inner.state.borrow().view {
            return;
        }
        self.inner.state.borrow_mut().view = Some(view);
        self.activate_button(view);
        if self.inner.state.borrow().preview_seconds.is_none()
            && let Err(err) = model::save_view(&self.inner.state_dir, view)
        {
            glib::g_warning!("neodesk-shell", "could not remember the switcher's view: {err}");
        }
        self.rebuild();
    }

    /// Switch to the selected window.
    pub fn activate(&self) {
        let chosen = {
            let state = self.inner.state.borrow();
            state.selected.map(|i| state.entries[i].window.clone())
        };
        if chosen.is_some() {
            self.close(chosen);
        }
    }

    // Input ----------------------------------------------------------------------------------------------------

    fn key(&self, keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
        use gtk::gdk::Key;
        let view = match keyval {
            Key::_1 | Key::KP_1 => Some(View::Grid),
            Key::_2 | Key::KP_2 => Some(View::List),
            Key::_3 | Key::KP_3 => Some(View::Gallery),
            _ => None,
        };
        match keyval {
            Key::Escape | Key::LaunchA => self.close(None),
            _ if state.contains(gtk::gdk::ModifierType::CONTROL_MASK) && view.is_some() => {
                self.set_view(view.unwrap_or(View::Grid));
            }
            Key::Left => self.move_selection(-1, 0),
            Key::Right => self.move_selection(1, 0),
            Key::Up => self.move_selection(0, -1),
            Key::Down => self.move_selection(0, 1),
            Key::Tab | Key::ISO_Left_Tab => {
                let back = state.contains(gtk::gdk::ModifierType::SHIFT_MASK) || keyval == Key::ISO_Left_Tab;
                self.move_selection(if back { -1 } else { 1 }, 0);
            }
            Key::Return | Key::KP_Enter => {
                if state.contains(gtk::gdk::ModifierType::SHIFT_MASK) {
                    let chosen = {
                        let s = self.inner.state.borrow();
                        s.selected.and_then(|i| s.entries.get(i)).map(|e| e.window.clone())
                    };
                    self.close_with_action(chosen, true);
                } else {
                    self.activate();
                }
            }
            _ => return false,
        }
        true
    }

    // Thumbnails -----------------------------------------------------------------------------------------------

    /// Start the captures once the window has drawn its next frame (at once when it has no frame clock).
    fn capture_after_frame(&self) {
        let Some(clock) = self.inner.window.frame_clock() else {
            self.capture_all();
            return;
        };
        let weak = Rc::downgrade(&self.inner);
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let once = Rc::clone(&handler);
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = once.borrow_mut().take() {
                clock.disconnect(id);
            }
            Self::with(&weak, Self::capture_all);
        });
        handler.replace(Some(id));
    }

    /// One capture per window, at the largest size any view shows it (the gallery preview); the smaller views scale
    /// the same texture down on the GPU.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // pixel widths
    fn capture_all(&self) {
        let geometry = self.geometry();
        let width_px = model::capture_width(self.gallery_size().0, geometry.screen_w, geometry.scale).max(1) as i32;
        let (generation, entries) = {
            let state = self.inner.state.borrow();
            (state.generation, state.entries.clone())
        };
        for entry in entries.into_iter().filter(|e| !e.window.stable_id.is_empty()) {
            let stable_id = entry.window.stable_id.clone();
            let Some(Ok(captured)) =
                self.inner.capturer.as_ref().map(|pool| pool.push_future(move || capture_scaled(&stable_id, width_px)))
            else {
                return; // no thread for the captures: the icons stay
            };
            let weak = Rc::downgrade(&self.inner);
            let address = entry.window.address.clone();
            glib::spawn_future_local(async move {
                let Ok(Some(picture)) = captured.await else { return }; // grim could not capture it: the icon stays
                Self::with(&weak, |switcher| switcher.deliver(generation, &address, &picture));
            });
        }
    }

    fn deliver(&self, generation: u64, address: &str, picture: &Pixels) {
        let pictures = {
            let mut state = self.inner.state.borrow_mut();
            if state.generation != generation {
                return; // closed (or opened again) since
            }
            // kept once, on the GPU (the capture's pixels go when `picture` does); mipmaps for the smaller views
            let texture = pictures::texture(&self.inner.window, picture, true);
            state.textures.insert(address.to_owned(), texture.clone());
            state
                .pictures
                .get(address)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p, texture.clone()))
                .collect::<Vec<_>>()
        };
        for ((stack, thumb), texture) in pictures {
            thumb.set_paintable(Some(&texture));
            stack.set_visible_child_name("shot");
        }
    }
}

/// Capture, decode and scale one window no wider than `width_px` (scaled here, so the GPU upload stays small): its
/// pixels (plain RGB), made off the main loop.
fn capture_scaled(stable_id: &str, width_px: i32) -> Option<Pixels> {
    let pixbuf = capture::decode_ppm(&capture::capture_window(stable_id)?)?;
    let pixbuf = if pixbuf.width() <= width_px {
        pixbuf
    } else {
        #[allow(clippy::cast_possible_truncation)] // pixel heights, rounded half to even as Python rounds
        let height =
            (f64::from(pixbuf.height()) * f64::from(width_px) / f64::from(pixbuf.width())).round_ties_even() as i32;
        pixbuf.scale_simple(width_px, height.max(1), gtk::gdk_pixbuf::InterpType::Bilinear).unwrap_or(pixbuf)
    };
    Some(Pixels {
        bytes: pixbuf.read_pixel_bytes(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: usize::try_from(pixbuf.rowstride()).unwrap_or(0),
        format: gtk::gdk::MemoryFormat::R8g8b8,
    })
}

/// Whether a click at (x, y) is on the background (not on a window, the search box or the view toggle).
fn on_background(window: &gtk::Window, x: f64, y: f64) -> bool {
    let mut picked = window.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(widget) = picked {
        if widget == *window.upcast_ref::<gtk::Widget>() {
            break;
        }
        if widget.has_css_class("hit") || widget.is::<gtk::Scrollbar>() {
            return false;
        }
        picked = widget.parent();
    }
    true
}
