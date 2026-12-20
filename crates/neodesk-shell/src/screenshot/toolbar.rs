// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The screenshot toolbar, laid out as macOS's (Shift+Command+5): close; capture the entire screen, a window, a
//! portion or a freehand outline; record the entire screen, a window or a portion; Options (the sound a recording
//! takes, and whether a whole-screen capture takes every screen); and the Capture (or Record) button. A frosted
//! glass bar in the theme's colours; every control has an accessible name.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use gtk::prelude::*;

use super::select::{Goal, Mode};
use crate::ui::a11y;

/// An icon's size, logical pixels.
const ICON_PX: i32 = 22;
const SPACING: i32 = 4;
/// The sounds a recording can take: (config name, label).
pub const SOUNDS: [(&str, &str); 4] = [
    ("none", "None"),
    ("system", "System sound"),
    ("microphone", "Microphone"),
    ("both", "System sound and microphone"),
];

const CSS: &str = "
.neodesk-screenshot-toolbar { border-radius: 16px; padding: 6px 8px; }
.neodesk-glass.neodesk-screenshot-toolbar button { border-radius: 9px; padding: 6px 8px; min-height: 0; min-width: 0;
  background: transparent; border: none; box-shadow: none; }
.neodesk-glass.neodesk-screenshot-toolbar button:hover { background: rgba(255, 255, 255, 0.10); }
.neodesk-glass.neodesk-screenshot-toolbar button:checked { background: rgba(255, 255, 255, 0.20); }
.neodesk-glass.neodesk-screenshot-toolbar button.capture { background: var(--neodesk-accent); color: var(--neodesk-bg);
  font-weight: bold; padding: 6px 16px; }
.neodesk-glass.neodesk-screenshot-toolbar button.capture:disabled { opacity: 0.5; }
.neodesk-screenshot-toolbar separator { margin: 4px 6px; min-width: 1px; background: rgba(255, 255, 255, 0.22); }
.neodesk-screenshot-options { padding: 10px 14px; border-radius: 14px; }
.neodesk-screenshot-options .heading { font-weight: bold; margin-top: 4px; }
.neodesk-screenshot-options radio:checked { background-image: none; background-color: var(--neodesk-accent);
  border-color: var(--neodesk-accent); color: var(--neodesk-bg); }
";

/// What an icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Glyph {
    Close,
    Screen,
    Window,
    Region,
    Lasso,
}

/// One mode's button: its mode, goal, glyph and name.
const BUTTONS: [(Mode, Goal, Glyph, &str); 7] = [
    (Mode::Screen, Goal::Picture, Glyph::Screen, "Capture Entire Screen"),
    (Mode::Window, Goal::Picture, Glyph::Window, "Capture Selected Window"),
    (Mode::Region, Goal::Picture, Glyph::Region, "Capture Selected Portion"),
    (Mode::Lasso, Goal::Picture, Glyph::Lasso, "Capture Freehand Selection"),
    (Mode::Screen, Goal::Video, Glyph::Screen, "Record Entire Screen"),
    (Mode::Window, Goal::Video, Glyph::Window, "Record Selected Window"),
    (Mode::Region, Goal::Video, Glyph::Region, "Record Selected Portion"),
];

type ModeHook = Box<dyn Fn(Mode, Goal)>;
type Hook = Box<dyn Fn()>;
type FlagHook = Box<dyn Fn(bool)>;
type SoundHook = Box<dyn Fn(&str)>;

#[derive(Default)]
struct Hooks {
    mode: Option<ModeHook>,
    capture: Option<Hook>,
    cancel: Option<Hook>,
    all_screens: Option<FlagHook>,
    sound: Option<SoundHook>,
}

struct Inner {
    bar: gtk::Box,
    modes: Vec<(Mode, Goal, gtk::ToggleButton)>,
    capture: gtk::Button,
    sounds: Vec<(&'static str, gtk::CheckButton)>,
    all_screens: gtk::CheckButton,
    this_screen: gtk::CheckButton,
    hooks: RefCell<Hooks>,
    /// Set while the toolbar changes its own buttons (their signals then say nothing).
    quiet: Cell<bool>,
    _style: gtk::CssProvider,
}

/// The toolbar.
#[derive(Clone)]
pub struct Toolbar(Rc<Inner>);

fn icon(glyph: Glyph, recording: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(ICON_PX).content_height(ICON_PX).build();
    area.set_draw_func(move |area, cr, width, height| {
        let colour = area.color();
        cr.set_source_rgba(
            f64::from(colour.red()),
            f64::from(colour.green()),
            f64::from(colour.blue()),
            f64::from(colour.alpha()),
        );
        cr.set_line_width(1.5);
        let (w, h) = (f64::from(width), f64::from(height));
        let _ = draw_glyph(cr, glyph, w, h);
        if recording {
            // a recording's mark: a filled dot in the lower right
            cr.new_sub_path();
            cr.arc(w - 5.0, h - 5.0, 3.5, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
    });
    area
}

fn draw_glyph(cr: &gtk::cairo::Context, glyph: Glyph, w: f64, h: f64) -> Result<(), gtk::cairo::Error> {
    match glyph {
        Glyph::Close => {
            cr.arc(w / 2.0, h / 2.0, w / 2.0 - 2.0, 0.0, 2.0 * PI);
            cr.stroke()?;
            let r = w / 6.0;
            cr.move_to(w / 2.0 - r, h / 2.0 - r);
            cr.line_to(w / 2.0 + r, h / 2.0 + r);
            cr.move_to(w / 2.0 + r, h / 2.0 - r);
            cr.line_to(w / 2.0 - r, h / 2.0 + r);
            cr.stroke()
        }
        Glyph::Screen => {
            cr.rectangle(2.5, 4.5, w - 5.0, h - 9.0);
            cr.stroke()
        }
        Glyph::Window => {
            cr.rectangle(3.5, 5.5, w - 7.0, h - 11.0);
            cr.stroke()?;
            cr.rectangle(3.5, 5.5, w - 7.0, 3.0);
            cr.fill()
        }
        Glyph::Region => {
            cr.set_dash(&[2.5, 2.0], 0.0);
            cr.rectangle(3.5, 5.5, w - 7.0, h - 11.0);
            cr.stroke()?;
            cr.set_dash(&[], 0.0);
            Ok(())
        }
        Glyph::Lasso => {
            cr.set_dash(&[2.5, 2.0], 0.0);
            cr.move_to(w * 0.3, h * 0.75);
            cr.curve_to(w * 0.05, h * 0.55, w * 0.15, h * 0.2, w * 0.5, h * 0.2);
            cr.curve_to(w * 0.9, h * 0.2, w * 0.95, h * 0.6, w * 0.65, h * 0.72);
            cr.curve_to(w * 0.5, h * 0.78, w * 0.4, h * 0.78, w * 0.3, h * 0.75);
            cr.stroke()?;
            cr.set_dash(&[], 0.0);
            Ok(())
        }
    }
}

fn separator() -> gtk::Separator {
    gtk::Separator::new(gtk::Orientation::Vertical)
}

impl Toolbar {
    /// The toolbar (not yet on a surface).
    #[must_use]
    pub fn new() -> Self {
        let style = crate::ui::style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let bar = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(SPACING)
            .accessible_role(gtk::AccessibleRole::Toolbar)
            .build();
        bar.add_css_class("neodesk-glass");
        bar.add_css_class("neodesk-screenshot-toolbar");
        a11y::name(&bar, "Screenshot toolbar", None);
        let close = gtk::Button::builder().child(&icon(Glyph::Close, false)).tooltip_text("Close").build();
        a11y::name(&close, "Close", None);
        bar.append(&close);
        bar.append(&separator());
        let mut modes = Vec::new();
        let mut first: Option<gtk::ToggleButton> = None;
        for (index, (mode, goal, glyph, name)) in BUTTONS.iter().enumerate() {
            if index == 4 {
                bar.append(&separator());
            }
            let button =
                gtk::ToggleButton::builder().child(&icon(*glyph, *goal == Goal::Video)).tooltip_text(*name).build();
            a11y::name(&button, name, None);
            match &first {
                Some(group) => button.set_group(Some(group)),
                None => first = Some(button.clone()),
            }
            bar.append(&button);
            modes.push((*mode, *goal, button));
        }
        bar.append(&separator());
        let (options, sounds, this_screen, all_screens) = options_menu();
        bar.append(&options);
        let capture = gtk::Button::with_label("Capture");
        capture.add_css_class("capture");
        a11y::name(&capture, "Capture", None);
        bar.append(&capture);
        let toolbar = Self(Rc::new(Inner {
            bar,
            modes,
            capture,
            sounds,
            all_screens,
            this_screen,
            hooks: RefCell::new(Hooks::default()),
            quiet: Cell::new(false),
            _style: style,
        }));
        toolbar.wire(&close);
        toolbar
    }

    fn wire(&self, close: &gtk::Button) {
        let weak = Rc::downgrade(&self.0);
        close.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade()
                && let Some(cancel) = &inner.hooks.borrow().cancel
            {
                cancel();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.capture.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade()
                && let Some(capture) = &inner.hooks.borrow().capture
            {
                capture();
            }
        });
        for (mode, goal, button) in &self.0.modes {
            let (weak, mode, goal) = (Rc::downgrade(&self.0), *mode, *goal);
            button.connect_toggled(move |button| {
                let Some(inner) = weak.upgrade() else { return };
                if !button.is_active() || inner.quiet.get() {
                    return;
                }
                Self(Rc::clone(&inner)).label_capture(goal);
                if let Some(hook) = &inner.hooks.borrow().mode {
                    hook(mode, goal);
                }
            });
        }
        for (name, button) in &self.0.sounds {
            let (weak, name) = (Rc::downgrade(&self.0), *name);
            button.connect_toggled(move |button| {
                let Some(inner) = weak.upgrade() else { return };
                if button.is_active()
                    && !inner.quiet.get()
                    && let Some(hook) = &inner.hooks.borrow().sound
                {
                    hook(name);
                }
            });
        }
        let weak = Rc::downgrade(&self.0);
        self.0.all_screens.connect_toggled(move |button| {
            let Some(inner) = weak.upgrade() else { return };
            if !inner.quiet.get()
                && let Some(hook) = &inner.hooks.borrow().all_screens
            {
                hook(button.is_active());
            }
        });
    }

    fn label_capture(&self, goal: Goal) {
        let label = if goal == Goal::Video { "Record" } else { "Capture" };
        self.0.capture.set_label(label);
        a11y::name(&self.0.capture, label, None);
    }

    /// The bar, to put on a surface.
    #[must_use]
    pub fn widget(&self) -> &gtk::Box {
        &self.0.bar
    }

    /// Called with the mode a button chooses.
    pub fn connect_mode(&self, hook: impl Fn(Mode, Goal) + 'static) {
        self.0.hooks.borrow_mut().mode = Some(Box::new(hook));
    }

    /// Called when Capture (or Record) is pressed.
    pub fn connect_capture(&self, hook: impl Fn() + 'static) {
        self.0.hooks.borrow_mut().capture = Some(Box::new(hook));
    }

    /// Called when Close is pressed.
    pub fn connect_cancel(&self, hook: impl Fn() + 'static) {
        self.0.hooks.borrow_mut().cancel = Some(Box::new(hook));
    }

    /// Called when "All screens" is chosen or not.
    pub fn connect_all_screens(&self, hook: impl Fn(bool) + 'static) {
        self.0.hooks.borrow_mut().all_screens = Some(Box::new(hook));
    }

    /// Called with the sound chosen (its config name).
    pub fn connect_sound(&self, hook: impl Fn(&str) + 'static) {
        self.0.hooks.borrow_mut().sound = Some(Box::new(hook));
    }

    /// Show `mode` for `goal` chosen, and the screens option.
    pub fn show_state(&self, mode: Mode, goal: Goal, all_screens: bool) {
        self.0.quiet.set(true);
        for (m, g, button) in &self.0.modes {
            button.set_active(*m == mode && *g == goal);
        }
        if all_screens {
            self.0.all_screens.set_active(true);
        } else {
            self.0.this_screen.set_active(true);
        }
        self.0.quiet.set(false);
        self.label_capture(goal);
    }

    /// Show the sound `name` (the config's) chosen.
    pub fn show_sound(&self, name: &str) {
        self.0.quiet.set(true);
        for (sound, button) in &self.0.sounds {
            if *sound == name {
                button.set_active(true);
            }
        }
        self.0.quiet.set(false);
    }

    /// Whether Capture can be pressed (something is chosen).
    pub fn set_capturable(&self, capturable: bool) {
        self.0.capture.set_sensitive(capturable);
    }

    /// Give Capture the keyboard (Enter takes what is chosen).
    pub fn focus_capture(&self) {
        self.0.capture.grab_focus();
    }
}

impl Default for Toolbar {
    fn default() -> Self {
        Self::new()
    }
}

/// Options: a menu button with the sound and screen choices.
fn options_menu() -> (gtk::MenuButton, Vec<(&'static str, gtk::CheckButton)>, gtk::CheckButton, gtk::CheckButton) {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.add_css_class("neodesk-glass");
    column.add_css_class("neodesk-screenshot-options");
    let heading = |text: &str| {
        let label = gtk::Label::builder().label(text).xalign(0.0).build();
        label.add_css_class("heading");
        label
    };
    column.append(&heading("Sound"));
    let mut sounds = Vec::new();
    let mut group: Option<gtk::CheckButton> = None;
    for (name, label) in SOUNDS {
        let check = gtk::CheckButton::with_label(label);
        a11y::name(&check, &format!("Sound: {label}"), None);
        match &group {
            Some(first) => check.set_group(Some(first)),
            None => group = Some(check.clone()),
        }
        column.append(&check);
        sounds.push((name, check));
    }
    column.append(&heading("Screens"));
    let this_screen = gtk::CheckButton::with_label("The screen under the pointer");
    a11y::name(&this_screen, "Screens: the screen under the pointer", None);
    let all_screens = gtk::CheckButton::with_label("All screens");
    a11y::name(&all_screens, "Screens: all screens", None);
    all_screens.set_group(Some(&this_screen));
    this_screen.set_active(true);
    column.append(&this_screen);
    column.append(&all_screens);
    let popover = gtk::Popover::builder().has_arrow(false).child(&column).build();
    a11y::name(&popover, "Options", None);
    let button = gtk::MenuButton::builder().label("Options").popover(&popover).direction(gtk::ArrowType::Up).build();
    a11y::name(&button, "Options", None);
    (button, sounds, this_screen, all_screens)
}
