// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The power menu surface: fuzzel's window, as a GTK 4 layer surface of the desktop process
//! (`neodesk.power_menu.window`).
//!
//! Like fuzzel it is an overlay-layer surface with exclusive keyboard focus, anchored nowhere (so the compositor
//! centres it on the focused output) and exactly as large as the menu; it shows the pixels [`render`] draws, at the
//! output's scale, one buffer pixel per device pixel. Keys go through fuzzel's bindings ([`model::press`]); the
//! pointer selects the row it moves onto and a left click chooses it, a right click cancels; losing the keyboard
//! closes the menu, as fuzzel exits then. [`PowerMenu::toggle`] is the power key: it opens a fresh menu, or closes an
//! open one without choosing (the script's `pkill -x fuzzel`).
//!
//! One change from fuzzel, the owner's (2026-11-23): the menu is frosted glass like NeoDesk's other panels. fuzzel's
//! window is translucent and nothing blurred what was behind it, so a light, detailed wallpaper was readable through
//! it; a layer under the picture now asks the compositor to blur what is behind it (`backdrop-filter`, which GTK
//! passes on through ext-background-effect), clipped to fuzzel's rounded window. The pixels drawn are fuzzel's,
//! unchanged: the picture itself is neither clipped nor blurred.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::LazyLock;

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use neodesk_services::theming;

use super::model::{self, Action, LINES, Menu, Modifiers, Outcome};
use super::render::{self, Output, Renderer};
use crate::ui::layer;
use crate::ui::overlay::close_on_switching;

const NAMESPACE: &str = "neodesk-power-menu";
const TITLE: &str = "Power";
const CSS_CLASS: &str = "neodesk-power-menu";
const FROST_CLASS: &str = "frost";
/// The frost behind the menu: the blur the OSD's card and the flyouts ask for.
pub const FROST_BLUR_PX: i32 = 18;
const BUTTON_LEFT: u32 = 1;
const BUTTON_RIGHT: u32 = 3; // a middle click pastes in fuzzel; there is nothing to paste into here

static CSS: LazyLock<String> = LazyLock::new(css);

/// The window shows only fuzzel's pixels, translucency included, over a layer of frost as round as fuzzel's window.
#[must_use]
pub fn css() -> String {
    format!(
        "window.{CSS_CLASS} {{ background: none; }}\n\
         window.{CSS_CLASS} .{FROST_CLASS} {{ backdrop-filter: blur({FROST_BLUR_PX}px); border-radius: {}px; }}",
        render::BORDER_RADIUS
    )
}

/// The modifiers a binding sees: those held, minus those the layout used to make the key (Shift for "!").
#[must_use]
pub fn modifiers(state: gtk::gdk::ModifierType, consumed: gtk::gdk::ModifierType) -> Modifiers {
    let effective = state & !consumed;
    Modifiers {
        ctrl: effective.contains(gtk::gdk::ModifierType::CONTROL_MASK),
        alt: effective.contains(gtk::gdk::ModifierType::ALT_MASK),
        shift: effective.contains(gtk::gdk::ModifierType::SHIFT_MASK),
    }
}

fn monitors(display: &gtk::gdk::Display) -> Vec<gtk::gdk::Monitor> {
    let list = display.monitors();
    (0..list.n_items()).filter_map(|i| list.item(i).and_downcast::<gtk::gdk::Monitor>()).collect()
}

/// Every output as fuzzel sees it (integer scale, mode size, physical size).
fn outputs(display: &gtk::gdk::Display) -> Vec<Output> {
    monitors(display)
        .iter()
        .map(|monitor| {
            let (geometry, scale) = (monitor.geometry(), monitor.scale_factor());
            Output {
                scale,
                width_px: geometry.width() * scale,
                height_px: geometry.height() * scale,
                width_mm: monitor.width_mm(),
                height_mm: monitor.height_mm(),
            }
        })
        .collect()
}

/// fuzzel's first guess before the compositor says: the outputs' scale if they all share one, else 1.
fn guess_scale(display: &gtk::gdk::Display) -> f64 {
    let mut scales: Vec<f64> = monitors(display).iter().map(gtk::gdk::Monitor::scale).collect();
    scales.dedup();
    match scales.as_slice() {
        [only] => *only,
        _ => 1.0,
    }
}

type RendererKey = (u64, u64, u64, String); // scale, points, dpi (their bits) and the theme

struct Inner {
    window: gtk::Window,
    picture: gtk::Picture,
    run: Box<dyn Fn(Action)>,
    menu: RefCell<Menu>,
    renderers: RefCell<HashMap<RendererKey, Rc<Renderer>>>,
    renderer: RefCell<Option<Rc<Renderer>>>,
    pointer: Cell<(i32, i32)>,
    was_active: Cell<bool>,
    shown_target: RefCell<Option<layer::ActiveTarget>>,
}

/// Owns the power menu's layer surface; [`PowerMenu::toggle`] opens or closes it.
#[derive(Clone)]
pub struct PowerMenu {
    inner: Rc<Inner>,
}

impl PowerMenu {
    /// Build the (hidden) surface; `run` carries out a chosen action.
    #[must_use]
    pub fn new(display: &gtk::gdk::Display, run: impl Fn(Action) + 'static) -> Self {
        theming::install(display, "power menu", CSS.as_str(), theming::APPLICATION);
        let window = gtk::Window::builder().title(TITLE).build();
        window.add_css_class(CSS_CLASS);
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &[], &[]);
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);
        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Fill).can_shrink(true).build();
        // The frost under the picture, as large as it (a layer of its own: frost on the picture would clip fuzzel's
        // antialiased corners to GTK's).
        let frost = gtk::Box::builder().css_classes([FROST_CLASS]).build();
        let layers = gtk::Overlay::builder().child(&frost).build();
        layers.add_overlay(&picture);
        layers.set_measure_overlay(&picture, true);
        window.set_child(Some(&layers));
        let menu = Self {
            inner: Rc::new(Inner {
                window,
                picture,
                run: Box::new(run),
                menu: RefCell::new(Menu::default()),
                renderers: RefCell::new(HashMap::new()),
                renderer: RefCell::new(None),
                pointer: Cell::new((0, 0)),
                was_active: Cell::new(false),
                shown_target: RefCell::new(None),
            }),
        };
        menu.connect();
        menu
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    fn connect(&self) {
        let window = &self.inner.window;
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&self.inner);
        keys.connect_key_pressed(move |controller, keyval, _code, state| {
            let consumed = controller
                .current_event()
                .and_then(|event| event.downcast::<gtk::gdk::KeyEvent>().ok())
                .map_or(gtk::gdk::ModifierType::empty(), |event| event.consumed_modifiers());
            Self::with(&weak, |menu| menu.press(keyval, state, consumed));
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(&self.inner);
        motion.connect_motion(move |_, x, y| Self::with(&weak, |menu| menu.move_pointer(x, y)));
        window.add_controller(motion);
        let click = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(&self.inner);
        click.connect_released(move |gesture, _n, _x, _y| {
            let button = gesture.current_button();
            Self::with(&weak, |menu| menu.click(button));
        });
        window.add_controller(click);
        let weak = Rc::downgrade(&self.inner);
        window.connect_is_active_notify(move |_| Self::with(&weak, Self::focus_changed));
        close_on_switching(window);
        let weak = Rc::downgrade(&self.inner);
        window.connect_close_request(move |_| {
            Self::with(&weak, Self::close);
            glib::Propagation::Stop // keep the window for the next open
        });
        let weak = Rc::downgrade(&self.inner);
        window.connect_realize(move |window| {
            let Some(surface) = window.surface() else { return };
            let weak = weak.clone();
            surface.connect_scale_notify(move |surface| {
                let scale = surface.scale();
                Self::with(&weak, |menu| {
                    let current = menu.inner.renderer.borrow().as_ref().map(|r| r.scale);
                    if current.is_some_and(|c| (c - scale).abs() > f64::EPSILON) {
                        menu.use_scale(scale);
                    }
                });
            });
        });
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Whether the menu is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.window.is_visible()
    }

    /// Open a fresh menu (or relocate onto the active monitor/workspace if open elsewhere), or close if open here.
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.is_open() && !layer::should_relocate(self.inner.shown_target.borrow().as_ref(), &layer::active_target())
        {
            self.close();
            return false;
        }
        self.inner.menu.replace(Menu::default());
        self.inner.pointer.set((0, 0));
        self.inner.was_active.set(false);
        let window = &self.inner.window;
        layer::place_on_active_target(window, &mut self.inner.shown_target.borrow_mut());
        let scale = window.surface().map_or_else(|| guess_scale(&WidgetExt::display(window)), |s| s.scale());
        if !self.use_scale(scale) {
            return false;
        }
        for renderer in self.inner.renderers.borrow().values() {
            renderer.input_offset.set(0); // fuzzel's per-window state starts over with each menu
        }
        window.present();
        true
    }

    /// Hide the menu.
    pub fn close(&self) {
        *self.inner.shown_target.borrow_mut() = None;
        self.inner.window.set_visible(false);
    }

    fn use_scale(&self, scale: f64) -> bool {
        let display = WidgetExt::display(&self.inner.window);
        let font = render::font_size(&outputs(&display), scale);
        let theme = theming::current();
        let key =
            (scale.to_bits(), font.0.to_bits(), font.1.to_bits(), theme.as_ref().map_or_default(|t| t.key.clone()));
        let existing = self.inner.renderers.borrow().get(&key).cloned();
        let renderer = match existing {
            Some(renderer) => renderer,
            None => match Renderer::new(scale, font, render::themed(theme.as_ref())) {
                Ok(renderer) => {
                    let renderer = Rc::new(renderer);
                    self.inner.renderers.borrow_mut().insert(key, Rc::clone(&renderer));
                    renderer
                }
                Err(err) => {
                    glib::g_warning!("neodesk-shell", "the power menu cannot load its font: {err}");
                    return false;
                }
            },
        };
        let (width, height) = renderer.logical_size();
        self.inner.renderer.replace(Some(renderer));
        self.inner.window.set_default_size(width, height);
        self.inner.picture.set_size_request(width, height);
        self.redraw();
        true
    }

    /// Show the menu's current state.
    pub fn redraw(&self) {
        let Some(renderer) = self.inner.renderer.borrow().clone() else { return };
        let image = match renderer.render(&self.inner.menu.borrow()) {
            Ok(image) => image,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "the power menu could not be drawn: {err}");
                return;
            }
        };
        let bytes = glib::Bytes::from_owned(image.pixels());
        let format = if cfg!(target_endian = "little") {
            gtk::gdk::MemoryFormat::B8g8r8a8Premultiplied
        } else {
            gtk::gdk::MemoryFormat::A8r8g8b8Premultiplied
        };
        let texture = gtk::gdk::MemoryTexture::new(image.width, image.height, format, &bytes, image.stride());
        self.inner.picture.set_paintable(Some(&texture));
    }

    fn finish(&self, outcome: Outcome) {
        if outcome == Outcome::Open {
            self.redraw();
            return;
        }
        self.close();
        let choice = self.inner.menu.borrow().choice.clone();
        if outcome == Outcome::Chosen
            && let Some(action) = choice.as_deref().and_then(model::action_for)
        {
            (self.inner.run)(action);
        }
    }

    /// A key press (keyval as GDK names it).
    pub fn press(&self, keyval: gtk::gdk::Key, state: gtk::gdk::ModifierType, consumed: gtk::gdk::ModifierType) {
        let name = keyval.name().map_or_default(|n| n.to_string());
        let text = keyval.to_unicode().filter(|c| *c != '\0').map_or_default(String::from);
        let outcome = model::press(&mut self.inner.menu.borrow_mut(), &name, modifiers(state, consumed), &text);
        self.finish(outcome);
    }

    #[allow(clippy::cast_possible_truncation)] // fuzzel: wl_fixed_to_int, then scaled
    fn buffer_point(&self, x: f64, y: f64) -> (i32, i32) {
        let scale = self.inner.renderer.borrow().as_ref().map_or(1.0, |r| r.scale);
        (render::roundf(scale * f64::from(x as i32)), render::roundf(scale * f64::from(y as i32)))
    }

    /// The pointer moved to (x, y) in the surface (logical pixels).
    pub fn move_pointer(&self, x: f64, y: f64) {
        let now = self.buffer_point(x, y);
        let before = self.inner.pointer.replace(now);
        let Some(renderer) = self.inner.renderer.borrow().clone() else { return };
        if before.0 == 0 || before.1 == 0 || before == now {
            return; // fuzzel only follows the pointer once it has really moved
        }
        let (row, selected) = {
            let menu = self.inner.menu.borrow();
            let (page, selected) = menu.page(LINES);
            let pointer = self.inner.pointer.get();
            (renderer.row_at(pointer.0, pointer.1, page.len()), selected)
        };
        if let Some(row) = row
            && row != selected
        {
            self.inner.menu.borrow_mut().select_row(row, LINES);
            self.redraw();
        }
    }

    /// A mouse button was released: left chooses the row the pointer last moved onto, right cancels.
    pub fn click(&self, button: u32) {
        if button == BUTTON_RIGHT {
            self.finish(Outcome::Cancelled);
            return;
        }
        let Some(renderer) = self.inner.renderer.borrow().clone() else { return };
        if button != BUTTON_LEFT {
            return;
        }
        let pointer = self.inner.pointer.get();
        let row = {
            let menu = self.inner.menu.borrow();
            renderer.row_at(pointer.0, pointer.1, menu.page(LINES).0.len())
        };
        if let Some(row) = row {
            let outcome = {
                let mut menu = self.inner.menu.borrow_mut();
                menu.select_row(row, LINES);
                menu.execute(false)
            };
            self.finish(outcome);
        }
    }

    fn focus_changed(&self) {
        if self.inner.window.is_active() {
            self.inner.was_active.set(true);
        } else if self.inner.was_active.get() && self.is_open() {
            self.close(); // fuzzel exits when it loses the keyboard
        }
    }
}
