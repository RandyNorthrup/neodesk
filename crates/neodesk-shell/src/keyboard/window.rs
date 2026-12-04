//! Frosted-glass bottom layer-shell On-Screen Keyboard (`neodesk keyboard`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};

use super::layout::{KeyAction, KeySpec, KeyboardState, ShiftMode};
use super::virtual_kb::VirtualKeyboard;
use crate::ui::{layer, style};

const NAMESPACE: &str = "neodesk-keyboard";
const TITLE: &str = "On-Screen Keyboard";
const KEYBOARD_HEIGHT: i32 = 252;

const CSS: &str = "
.neodesk-osk-panel {
  padding: 12px 16px 14px 16px;
  border-radius: 20px 20px 0 0;
}
.neodesk-glass .neodesk-osk-key {
  min-height: 46px;
  min-width: 44px;
  padding: 4px 10px;
  border-radius: 10px;
  font-size: 16px;
  font-weight: 600;
  background: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.08);
}
.neodesk-glass .neodesk-osk-key:hover {
  background: rgba(255, 255, 255, 0.16);
}
.neodesk-glass .neodesk-osk-key:active {
  background: rgba(255, 255, 255, 0.24);
}
.neodesk-glass .neodesk-osk-mod {
  background: rgba(255, 255, 255, 0.05);
  font-size: 14px;
}
.neodesk-glass .neodesk-osk-active {
  background: rgba(255, 255, 255, 0.26);
  border-color: rgba(255, 255, 255, 0.45);
}
";

struct Inner {
    window: gtk::Window,
    rows_box: gtk::Box,
    state: RefCell<KeyboardState>,
    vkb: RefCell<Option<VirtualKeyboard>>,
    shown: Cell<bool>,
    _css: gtk::CssProvider,
}

/// Resident native On-Screen Keyboard surface (`KeyboardMode::None` so target windows keep focus).
#[derive(Clone)]
pub struct OnScreenKeyboard {
    inner: Rc<Inner>,
}

impl OnScreenKeyboard {
    /// Construct the hidden bottom-anchored glass keyboard surface.
    #[must_use]
    pub fn new() -> Self {
        let css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 10);
        let window = gtk::Window::builder()
            .title(TITLE)
            .decorated(false)
            .focusable(false)
            .can_focus(false)
            .default_height(KEYBOARD_HEIGHT)
            .build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::None);
        layer::anchor(&window, &[Edge::Bottom, Edge::Left, Edge::Right], &[]);
        gtk4_layer_shell::LayerShell::auto_exclusive_zone_enable(&window);
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let rows_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::Center)
            .css_classes(["neodesk-glass", "neodesk-osk-panel"])
            .build();
        window.set_child(Some(&rows_box));

        let osk = Self {
            inner: Rc::new(Inner {
                window,
                rows_box,
                state: RefCell::new(KeyboardState::default()),
                vkb: RefCell::new(None),
                shown: Cell::new(false),
                _css: css,
            }),
        };
        osk.rebuild_rows();
        let weak = Rc::downgrade(&osk.inner);
        osk.inner.window.connect_close_request(move |_| {
            Self::with(&weak, Self::hide);
            glib::Propagation::Stop
        });
        osk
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
        self.rebuild_rows();
        self.inner.shown.set(true);
        self.inner.window.set_visible(true);
        self.inner.window.present();
    }

    /// Hide the on-screen keyboard and release its virtual keyboard device.
    pub fn hide(&self) {
        self.inner.shown.set(false);
        self.inner.window.set_visible(false);
        self.inner.vkb.replace(None);
    }

    /// Underlying window (for latency tracking).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Handle a warm-socket `keyboard` request (`toggle`, `open`, `close`).
    ///
    /// # Errors
    /// Returns an error if the action is unknown.
    pub fn handle_request(&self, action: &str) -> Result<serde_json::Value, String> {
        match action {
            "" | "toggle" => Ok(serde_json::json!({"open": self.toggle()})),
            "open" => {
                self.open();
                Ok(serde_json::json!({"open": true}))
            }
            "close" => {
                self.hide();
                Ok(serde_json::json!({"open": false}))
            }
            other => Err(format!(
                "keyboard: unknown action {} (toggle, open, close)",
                neodesk_core::pyrepr::string(other)
            )),
        }
    }

    fn rebuild_rows(&self) {
        while let Some(child) = self.inner.rows_box.first_child() {
            self.inner.rows_box.remove(&child);
        }
        let snapshot = self.inner.state.borrow().clone();
        for row_keys in snapshot.rows() {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .halign(gtk::Align::Center)
                .build();
            for &spec in row_keys {
                let label = snapshot.display_label(spec);
                let a11y = snapshot.accessible_name(spec);
                let mut classes = vec!["neodesk-osk-key"];
                if is_modifier_key(spec) {
                    classes.push("neodesk-osk-mod");
                }
                if is_active_key(&snapshot, spec) {
                    classes.push("neodesk-osk-active");
                }
                let btn = gtk::Button::builder()
                    .label(&label)
                    .can_focus(false)
                    .focusable(false)
                    .width_request(key_width(spec))
                    .css_classes(classes)
                    .build();
                btn.update_property(&[gtk::accessible::Property::Label(a11y)]);
                let weak = Rc::downgrade(&self.inner);
                btn.connect_clicked(move |_| {
                    Self::with(&weak, |this| this.on_key_clicked(spec));
                });
                row.append(&btn);
            }
            self.inner.rows_box.append(&row);
        }
    }

    fn on_key_clicked(&self, spec: KeySpec) {
        let action = self.inner.state.borrow_mut().press(spec);
        match action {
            KeyAction::Send { code, modifiers } => {
                if let Some(vkb) = self.inner.vkb.borrow_mut().as_mut() {
                    vkb.tap(code, modifiers);
                }
                self.rebuild_rows();
            }
            KeyAction::Refresh => self.rebuild_rows(),
            KeyAction::Hide => self.hide(),
        }
    }

    fn with(weak: &Weak<Inner>, f: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            f(&Self { inner });
        }
    }
}

impl Default for OnScreenKeyboard {
    fn default() -> Self {
        Self::new()
    }
}

const fn is_modifier_key(spec: KeySpec) -> bool {
    matches!(spec, KeySpec::Shift | KeySpec::ToggleSymbols | KeySpec::Ctrl | KeySpec::Alt | KeySpec::Hide)
}

const fn is_active_key(state: &KeyboardState, spec: KeySpec) -> bool {
    match spec {
        KeySpec::Shift => !matches!(state.shift, ShiftMode::Off),
        KeySpec::Ctrl => state.ctrl,
        KeySpec::Alt => state.alt,
        _ => false,
    }
}

const fn key_width(spec: KeySpec) -> i32 {
    match spec {
        KeySpec::Special { weight, .. } => (weight as i32) * 6,
        KeySpec::Shift | KeySpec::ToggleSymbols => 78,
        KeySpec::Ctrl | KeySpec::Alt | KeySpec::Hide => 62,
        KeySpec::Char { .. } => 60,
    }
}
