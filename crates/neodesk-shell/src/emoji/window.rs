// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass Emoji & Symbol Picker overlay (`neodesk emoji`).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use neodesk_core::paths::XdgDirs;
use neodesk_services::theming;

use super::catalog::{Category, RecentStore, SkinTone, find_by_glyph, render_glyph, search};
use crate::ui::layer;
use crate::ui::overlay::close_on_switching;

const NAMESPACE: &str = "neodesk-emoji";
const TITLE: &str = "Emoji & Symbol Picker";
const PANEL_WIDTH: i32 = 436;
const PANEL_HEIGHT: i32 = 460;

const CSS: &str = "
window.neodesk-emoji {
  background: transparent;
}
.neodesk-emoji-panel {
  min-width: 420px;
  padding: 16px 18px 14px 18px;
  border-radius: 22px;
}
.neodesk-emoji-search {
  border-radius: 12px;
  padding: 6px 10px;
}
.neodesk-emoji-cats {
  margin: 8px 0;
}
.neodesk-glass .neodesk-emoji-cat {
  min-width: 0;
  border-radius: 999px;
  padding: 4px 2px;
  font-family: 'Noto Color Emoji', 'Apple Color Emoji', 'Twemoji', emoji, sans-serif;
  font-size: 16px;
  background: transparent;
  border: none;
}
.neodesk-glass .neodesk-emoji-cat:checked {
  background: rgba(183, 110, 121, 0.34);
  border: 1px solid rgba(224, 191, 184, 0.45);
  font-weight: 700;
}
.neodesk-glass .neodesk-emoji-tone {
  min-width: 20px;
  min-height: 20px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid transparent;
}
.neodesk-glass .neodesk-emoji-tone:checked {
  border-color: rgba(255, 255, 255, 0.85);
}
.neodesk-glass .neodesk-tone-0 { background: #f7c948; }
.neodesk-glass .neodesk-tone-1 { background: #f5d7c4; }
.neodesk-glass .neodesk-tone-2 { background: #e0b592; }
.neodesk-glass .neodesk-tone-3 { background: #c68e65; }
.neodesk-glass .neodesk-tone-4 { background: #96613d; }
.neodesk-glass .neodesk-tone-5 { background: #5c3c28; }
.neodesk-emoji-grid {
  background: transparent;
}
.neodesk-emoji-grid flowboxchild {
  padding: 0;
  border-radius: 10px;
  background: transparent;
  border: 1px solid transparent;
  outline: none;
}
.neodesk-emoji-grid flowboxchild:selected,
.neodesk-emoji-grid flowboxchild:focus {
  background: rgba(183, 110, 121, 0.34);
  border-color: rgba(224, 191, 184, 0.55);
  box-shadow: none;
}
.neodesk-glass .neodesk-emoji-cell {
  min-width: 42px;
  min-height: 42px;
  padding: 0;
  font-family: 'Noto Color Emoji', 'Apple Color Emoji', 'Twemoji', emoji, sans-serif;
  font-size: 24px;
  border-radius: 10px;
  background: transparent;
  border: none;
}
.neodesk-glass .neodesk-emoji-cell:hover,
.neodesk-glass .neodesk-emoji-cell:focus-visible {
  background: rgba(224, 191, 184, 0.16);
}
.neodesk-emoji-status {
  font-size: 12px;
  opacity: 0.78;
  margin-top: 8px;
}
";

struct DisplayedGlyph {
    glyph: String,
    name: String,
}

struct Inner {
    window: gtk::Window,
    search: gtk::SearchEntry,
    grid: gtk::FlowBox,
    status: gtk::Label,
    recent: RefCell<RecentStore>,
    category: Cell<Category>,
    tone: Cell<SkinTone>,
    displayed: RefCell<Vec<DisplayedGlyph>>,
    shown: Cell<bool>,
    shown_target: RefCell<Option<layer::ActiveTarget>>,
}

/// Resident Emoji & Symbol Picker layer-shell overlay.
#[derive(Clone)]
pub struct EmojiPicker {
    inner: Rc<Inner>,
}

impl EmojiPicker {
    /// Construct the hidden Emoji & Symbol Picker surface.
    #[must_use]
    pub fn new(dirs: &XdgDirs) -> Self {
        if let Some(display) = gtk::gdk::Display::default() {
            theming::install(&display, "emoji", CSS, theming::ABOVE_APPLICATION);
        }
        let window = gtk::Window::builder()
            .title(TITLE)
            .decorated(false)
            .default_width(PANEL_WIDTH)
            .default_height(PANEL_HEIGHT)
            .resizable(false)
            .build();
        window.add_css_class("neodesk-surface");
        window.add_css_class("neodesk-emoji");
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &[], &[]);
        window.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .css_classes(["neodesk-glass", "neodesk-emoji-panel"])
            .width_request(PANEL_WIDTH)
            .height_request(PANEL_HEIGHT)
            .build();

        let top_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(8).build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search Emoji & Symbols…")
            .hexpand(true)
            .css_classes(["neodesk-emoji-search"])
            .build();
        search.update_property(&[gtk::accessible::Property::Label("Search Emoji")]);
        top_row.append(&search);

        let (tone_box, tone_buttons) = build_tone_picker();
        top_row.append(&tone_box);
        panel.append(&top_row);

        let recent = RecentStore::load(&dirs.state_dir());
        let initial_cat = if recent.items().is_empty() { Category::Smileys } else { Category::Recent };
        let (cat_box, cat_buttons) = build_category_bar(initial_cat);
        panel.append(&cat_box);

        let grid = gtk::FlowBox::builder()
            .homogeneous(true)
            .max_children_per_line(8)
            .min_children_per_line(8)
            .row_spacing(4)
            .column_spacing(4)
            .selection_mode(gtk::SelectionMode::Single)
            .css_classes(["neodesk-emoji-grid"])
            .build();
        grid.update_property(&[gtk::accessible::Property::Label("Emoji grid")]);

        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&grid)
            .build();
        panel.append(&scroll);

        let status = gtk::Label::builder()
            .label("Click or press Enter to copy (Shift keeps open)")
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["neodesk-emoji-status"])
            .build();
        panel.append(&status);
        window.set_child(Some(&panel));

        let picker = Self {
            inner: Rc::new(Inner {
                window,
                search,
                grid,
                status,
                recent: RefCell::new(recent),
                category: Cell::new(initial_cat),
                tone: Cell::new(SkinTone::Default),
                displayed: RefCell::new(Vec::new()),
                shown: Cell::new(false),
                shown_target: RefCell::new(None),
            }),
        };
        picker.connect(&cat_buttons, &tone_buttons);
        picker
    }

    /// Toggle visibility of the Emoji & Symbol Picker (relocating onto the active monitor/workspace if open elsewhere).
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.inner.shown.get()
            && !layer::should_relocate(self.inner.shown_target.borrow().as_ref(), &layer::active_target())
        {
            self.hide();
            false
        } else {
            self.open();
            true
        }
    }

    /// Open and focus the picker.
    pub fn open(&self) {
        self.inner.search.set_text("");
        self.populate();
        layer::place_on_active_target(&self.inner.window, &mut self.inner.shown_target.borrow_mut());
        self.inner.shown.set(true);
        self.inner.window.set_visible(true);
        self.inner.window.present();
        self.inner.search.grab_focus();
    }

    /// Hide the picker.
    pub fn hide(&self) {
        *self.inner.shown_target.borrow_mut() = None;
        self.inner.shown.set(false);
        self.inner.window.set_visible(false);
    }

    /// Underlying window (for latency tracking).
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    fn populate(&self) {
        while let Some(child) = self.inner.grid.first_child() {
            self.inner.grid.remove(&child);
        }
        let query = self.inner.search.text().to_string();
        let cat = self.inner.category.get();
        let tone = self.inner.tone.get();

        let items: Vec<DisplayedGlyph> = if query.trim().is_empty() && cat == Category::Recent {
            self.inner
                .recent
                .borrow()
                .items()
                .iter()
                .map(|g| DisplayedGlyph {
                    glyph: g.clone(),
                    name: find_by_glyph(g).map_or_else(|| g.clone(), |e| e.name.to_owned()),
                })
                .collect()
        } else {
            search(&query, cat)
                .into_iter()
                .map(|entry| DisplayedGlyph { glyph: render_glyph(entry, tone), name: entry.name.to_owned() })
                .collect()
        };

        if items.is_empty() {
            self.inner.status.set_label(if query.trim().is_empty() && cat == Category::Recent {
                "No recently used emoji yet"
            } else {
                "No matching emoji or symbols"
            });
        } else {
            self.inner.status.set_label(&format!("{} {} — Enter to copy", items[0].glyph, items[0].name));
        }

        for item in &items {
            let btn = gtk::Button::builder()
                .label(&item.glyph)
                .tooltip_text(&item.name)
                .css_classes(["neodesk-emoji-cell"])
                .build();
            btn.update_property(&[gtk::accessible::Property::Label(&item.name)]);

            let glyph = item.glyph.clone();
            let name = item.name.clone();
            let weak_click = Rc::downgrade(&self.inner);
            btn.connect_clicked(move |b| {
                let keep_open = b
                    .display()
                    .default_seat()
                    .and_then(|s| s.keyboard())
                    .is_some_and(|kb| kb.modifier_state().contains(gtk::gdk::ModifierType::SHIFT_MASK));
                Self::with(&weak_click, |this| this.pick(&glyph, &name, keep_open));
            });

            let hover = gtk::EventControllerMotion::new();
            let hover_label = format!("{} {}", item.glyph, item.name);
            let weak_hover = Rc::downgrade(&self.inner);
            hover.connect_enter(move |_, _, _| {
                Self::with(&weak_hover, |this| this.inner.status.set_label(&hover_label));
            });
            btn.add_controller(hover);

            self.inner.grid.append(&btn);
        }
        if let Some(first) = self.inner.grid.child_at_index(0) {
            self.inner.grid.select_child(&first);
        }
        self.inner.displayed.replace(items);
    }

    fn pick(&self, glyph: &str, name: &str, keep_open: bool) {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(glyph);
        }
        self.inner.recent.borrow_mut().record(glyph);
        self.inner.status.set_label(&format!("Copied {glyph} {name}"));
        if !keep_open {
            self.hide();
        }
    }

    fn connect(&self, cat_buttons: &[(Category, gtk::ToggleButton)], tone_buttons: &[(SkinTone, gtk::ToggleButton)]) {
        let weak = Rc::downgrade(&self.inner);
        self.inner.search.connect_search_changed(move |_| {
            Self::with(&weak, Self::populate);
        });

        for &(cat, ref btn) in cat_buttons {
            let weak = Rc::downgrade(&self.inner);
            btn.connect_toggled(move |b| {
                if b.is_active() {
                    Self::with(&weak, |this| {
                        this.inner.category.set(cat);
                        this.inner.search.set_text("");
                        this.populate();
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
                        this.populate();
                    });
                }
            });
        }

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&self.inner);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(inner) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let this = Self { inner };
            match key {
                gtk::gdk::Key::Escape => {
                    this.hide();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                    let selected_idx = this
                        .inner
                        .grid
                        .selected_children()
                        .first()
                        .and_then(|c| usize::try_from(c.index()).ok())
                        .unwrap_or(0);
                    let picked =
                        this.inner.displayed.borrow().get(selected_idx).map(|d| (d.glyph.clone(), d.name.clone()));
                    if let Some((glyph, name)) = picked {
                        this.pick(&glyph, &name, mods.contains(gtk::gdk::ModifierType::SHIFT_MASK));
                    }
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.inner.window.add_controller(keys);

        let weak = Rc::downgrade(&self.inner);
        self.inner.window.connect_close_request(move |_| {
            Self::with(&weak, Self::hide);
            glib::Propagation::Stop
        });
        close_on_switching(&self.inner.window);
    }

    fn with(weak: &Weak<Inner>, f: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            f(&Self { inner });
        }
    }
}

fn build_category_bar(initial: Category) -> (gtk::Box, Vec<(Category, gtk::ToggleButton)>) {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .homogeneous(true)
        .spacing(2)
        .hexpand(true)
        .css_classes(["neodesk-emoji-cats"])
        .build();
    let mut group_head: Option<gtk::ToggleButton> = None;
    let mut buttons = Vec::with_capacity(Category::ALL.len());
    for cat in Category::ALL {
        let icon = gtk::Label::new(Some(cat.icon()));
        let btn = gtk::ToggleButton::builder()
            .child(&icon)
            .tooltip_text(cat.label())
            .active(cat == initial)
            .css_classes(["neodesk-emoji-cat"])
            .build();
        btn.update_property(&[gtk::accessible::Property::Label(cat.label())]);
        if let Some(head) = &group_head {
            btn.set_group(Some(head));
        } else {
            group_head = Some(btn.clone());
        }
        row.append(&btn);
        buttons.push((cat, btn));
    }
    (row, buttons)
}

fn build_tone_picker() -> (gtk::Box, Vec<(SkinTone, gtk::ToggleButton)>) {
    let row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(4).valign(gtk::Align::Center).build();
    let mut group_head: Option<gtk::ToggleButton> = None;
    let mut buttons = Vec::with_capacity(SkinTone::ALL.len());
    for (idx, tone) in SkinTone::ALL.into_iter().enumerate() {
        let class_name = format!("neodesk-tone-{idx}");
        let btn = gtk::ToggleButton::builder()
            .active(tone == SkinTone::Default)
            .tooltip_text(tone.label())
            .css_classes(["neodesk-emoji-tone", &class_name])
            .build();
        btn.update_property(&[gtk::accessible::Property::Label(tone.label())]);
        if let Some(head) = &group_head {
            btn.set_group(Some(head));
        } else {
            group_head = Some(btn.clone());
        }
        row.append(&btn);
        buttons.push((tone, btn));
    }
    (row, buttons)
}
