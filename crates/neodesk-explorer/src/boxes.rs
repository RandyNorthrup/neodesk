// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What is on screen and exactly where, for the look checks (AC-FILES-1-6): every shown widget of every File Explorer
//! window, dialog and menu with its style classes, its box, its text's font and colour. The accessibility tree has
//! only what a screen reader is told; the rules about sizes, spacing and text are about the boxes themselves.

use gtk::pango;
use gtk::prelude::*;
use serde_json::{Value, json};

/// How many widgets one answer holds (a message on the socket is at most 64 KiB).
const PAGE: usize = 100;

/// Every shown widget, outermost first, a page of them from `skip` on. A box is in its own surface's logical pixels; `surface` says which surface,
/// and `at` where that surface is in its window's (a menu is a surface of its own).
#[must_use]
pub fn page(skip: usize) -> Value {
    let mut found = Vec::new();
    for window in gtk::Window::list_toplevels() {
        if let Some(window) = window.downcast_ref::<gtk::Window>()
            && window.is_mapped()
        {
            let title = window.title().map(|t| t.to_string()).unwrap_or_default();
            walk(window.upcast_ref(), &title, 0, &mut found);
        }
    }
    Value::Array(found.into_iter().skip(skip).take(PAGE).collect())
}

/// The open menus' openings (THEME-08), outermost first: how far each was from its place when it began (null: it
/// opened at once), how far it is now, and how high it is. Quick enough to be asked every frame of an opening.
#[must_use]
pub fn menus() -> Value {
    fn collect(widget: &gtk::Widget, found: &mut Vec<Value>) {
        if !widget.is_mapped() {
            return;
        }
        if let Some(menu) = widget.downcast_ref::<crate::menu_popover::MenuPopover>() {
            let (from, now, opening) = menu.slide();
            let height = menu.child().and_then(|child| child.parent()).map_or_else(|| menu.height(), |c| c.height());
            let classes: Vec<String> = menu.css_classes().iter().map(ToString::to_string).collect();
            found.push(json!({
                "from": from, "now": now, "opening": opening, "height": height, "fade": menu.fade(), "classes": classes,
            }));
        }
        let mut child = widget.first_child();
        while let Some(next) = child {
            collect(&next, found);
            child = next.next_sibling();
        }
    }
    let mut found = Vec::new();
    for window in gtk::Window::list_toplevels() {
        if let Some(window) = window.downcast_ref::<gtk::Window>() {
            collect(window.upcast_ref(), &mut found);
        }
    }
    Value::Array(found)
}

fn walk(widget: &gtk::Widget, window: &str, depth: usize, found: &mut Vec<Value>) {
    if !widget.is_mapped() || !widget.is_visible() {
        return;
    }
    if let Some(native) = widget.native()
        && let Some(bounds) = widget.compute_bounds(&native)
    {
        let (left, top) = native.surface_transform();
        let popup = native.surface().and_downcast::<gtk::gdk::Popup>();
        // where its surface is in its window's: a popup's place is in its parent's surface, which for a submenu is its
        // menu's own popup
        let mut at = (0, 0);
        let mut surface = popup.clone();
        while let Some(inner) = surface {
            at = (at.0 + inner.position_x(), at.1 + inner.position_y());
            surface = inner.parent().and_downcast::<gtk::gdk::Popup>();
        }
        let label = widget.downcast_ref::<gtk::Label>();
        let font = label.and_then(font_of);
        let color = widget.color();
        found.push(json!({
            "window": window,
            "popup": popup.is_some(),
            "at": [at.0, at.1],
            "depth": depth,
            "kind": widget.type_().name(),
            "node": widget.css_name().as_str(),
            "classes": widget.css_classes().iter().map(ToString::to_string).collect::<Vec<_>>(),
            "box": [
                f64::from(bounds.x()) + left, f64::from(bounds.y()) + top,
                f64::from(bounds.width()), f64::from(bounds.height()),
            ],
            "text": label.map(|l| l.text().to_string()),
            // what a label's text takes, laid out at the width it has (wrapped or cut with "…" as it says), and the
            // label's content box: a box smaller than its text clips it (A11Y-03)
            "least": label.map(|l| {
                let (width, height) = l.layout().pixel_size();
                [width, height]
            }),
            "content": label.map(|l| [l.width(), l.height()]),
            // a menu's opening (THEME-08): how far it was from its place when it began (null: at once), and now
            "slide": widget.downcast_ref::<crate::menu_popover::MenuPopover>().map(|menu| {
                let (from, now, opening) = menu.slide();
                json!({ "from": from, "now": now, "opening": opening })
            }),
            "xalign": label.map(gtk::Label::xalign),
            "font_px": font.as_ref().map(|(size, _, _)| *size),
            "font_weight": font.as_ref().map(|(_, weight, _)| *weight),
            "font_face": font.and_then(|(_, _, face)| face),
            "color": [color.red(), color.green(), color.blue(), color.alpha()],
            "opacity": widget.opacity(),
            "icon_px": widget.downcast_ref::<gtk::Image>().map(gtk::Image::pixel_size),
            "icon_name": widget.downcast_ref::<gtk::Image>().and_then(gtk::Image::icon_name).map(|n| n.to_string()),
            // an image of a themed icon: its names, the first the theme has being the one drawn
            "icon_names": widget
                .downcast_ref::<gtk::Image>()
                .and_then(gtk::Image::gicon)
                .and_downcast::<gio::ThemedIcon>()
                .map(|icon| icon.names().iter().map(ToString::to_string).collect::<Vec<_>>()),
            // an image of a file (a theme's largest drawing, `icons::largest`), or of its pixels (`icons::drawn`): its path
            "icon_file": widget
                .downcast_ref::<gtk::Image>()
                .and_then(|image| {
                    let file = image.gicon().and_downcast::<gio::FileIcon>().and_then(|icon| icon.file().path());
                    file.or_else(|| image.paintable().and_then(|pixels| crate::icons::drawing_of(&pixels)))
                })
                .map(|path| path.display().to_string()),
            // an image of a picture file (a thumbnail): its path
            "image_file": widget.downcast_ref::<gtk::Image>().and_then(gtk::Image::file).map(|f| f.to_string()),
            "selected": widget.state_flags().contains(gtk::StateFlags::SELECTED),
            "sensitive": widget.is_sensitive(),
        }));
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        walk(&next, window, depth + 1, found);
        child = next.next_sibling();
    }
}

/// The font a label is drawn with: its size in pixels, its weight, and the family of the face the font map found for
/// it (what is drawn, where the description only says what was asked for).
fn font_of(label: &gtk::Label) -> Option<(f64, i32, Option<String>)> {
    let context = label.pango_context();
    let font = context.font_description()?;
    let size = f64::from(font.size()) / f64::from(pango::SCALE);
    let pixels = if font.is_size_absolute() { size } else { size * pangocairo_resolution(label) / POINTS_PER_INCH };
    let face = context.load_font(&font).and_then(|found| found.describe().family()).map(|family| family.to_string());
    Some((pixels, glib::translate::IntoGlib::into_glib(font.weight()), face))
}

const POINTS_PER_INCH: f64 = 72.0;
const DEFAULT_DPI: f64 = 96.0;

/// The text resolution GTK lays `label` out at.
fn pangocairo_resolution(label: &gtk::Label) -> f64 {
    let dpi = label.settings().gtk_xft_dpi();
    if dpi > 0 { f64::from(dpi) / f64::from(pango::SCALE) } else { DEFAULT_DPI }
}
