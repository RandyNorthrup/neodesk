// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass toast stack for active desktop notifications.
//!
//! Anchored on the overlay layer according to `[notifications] position` (`top-right` by default, below the bar),
//! taking no keyboard focus and hiding completely when no toast is active.

use std::path::Path;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_services::notifications::{AnchorPosition, ImageData, Notification, Urgency};
use neodesk_services::theming;

use crate::ui::layer;

/// Layer-shell namespace and CSS root class.
pub const NAMESPACE: &str = "neodesk-notifications";
/// Margin from the anchored screen edge(s), in logical pixels.
pub const MARGIN: i32 = 12;
/// Fixed width of each toast card, in logical pixels.
pub const CARD_WIDTH: i32 = 360;
/// Gap between stacked toast cards, in logical pixels.
const STACK_SPACING: i32 = 10;
const HEADER_SPACING: i32 = 8;
const BODY_SPACING: i32 = 4;
const ACTIONS_SPACING: i32 = 6;
const ACTIONS_MARGIN_TOP: i32 = 8;
const PROGRESS_MARGIN_TOP: i32 = 6;
const ICON_SIZE_PX: i32 = 28;
const BODY_MAX_LINES: i32 = 4;
const SUMMARY_MAX_LINES: i32 = 2;
const LEFT_BUTTON: u32 = 1;
const RIGHT_BUTTON: u32 = 3;

const CSS: &str = concat!(
    "
window.neodesk-notifications { background: transparent; }
window.neodesk-notifications .notif-stack { padding: 0; }
window.neodesk-notifications .panel { ",
    neodesk_services::panel_glass!(),
    " }
window.neodesk-notifications .panel.notif-card {
  border-top: 1px solid rgba(224, 191, 184, 0.34);
  border-radius: 16px;
  padding: 12px 14px;
}
window.neodesk-notifications .panel.notif-card.critical {
  border: 1.5px solid #e0bfb8;
}
window.neodesk-notifications .notif-icon {
  color: #b76e79;
  -gtk-icon-size: 28px;
  margin-right: 10px;
}
window.neodesk-notifications .notif-app {
  font-size: 8.5pt;
  color: rgba(224, 191, 184, 0.62);
}
window.neodesk-notifications .notif-summary {
  font-weight: bold;
  font-size: 10.5pt;
  color: #f0d4cf;
}
window.neodesk-notifications .panel.notif-card.critical .notif-summary {
  color: #ffffff;
}
window.neodesk-notifications .notif-body {
  font-size: 9.5pt;
  color: rgba(240, 212, 207, 0.84);
}
window.neodesk-notifications .notif-close {
  background: transparent;
  border: none;
  box-shadow: none;
  color: rgba(224, 191, 184, 0.65);
  min-width: 24px;
  min-height: 24px;
  padding: 0;
  border-radius: 999px;
}
window.neodesk-notifications .notif-close:hover {
  background: rgba(224, 191, 184, 0.16);
  color: #ffffff;
}
window.neodesk-notifications .notif-actions {
  margin-top: 8px;
}
window.neodesk-notifications .notif-actions > flowboxchild {
  padding: 0;
  background: transparent;
  border: none;
}
window.neodesk-notifications .notif-action {
  background: rgba(224, 191, 184, 0.14);
  border: 1px solid rgba(224, 191, 184, 0.28);
  border-radius: 10px;
  color: #f0d4cf;
  padding: 4px 10px;
  font-size: 9pt;
  min-height: 26px;
}
window.neodesk-notifications .notif-action:hover {
  background: rgba(183, 110, 121, 0.35);
  border-color: rgba(224, 191, 184, 0.55);
  color: #ffffff;
}
window.neodesk-notifications progressbar trough {
  background: rgba(224, 191, 184, 0.18);
  min-height: 5px;
  border-radius: 3px;
  border: none;
}
window.neodesk-notifications progressbar progress {
  background: linear-gradient(90deg, #b76e79, #e0bfb8);
  min-height: 5px;
  border-radius: 3px;
  border: none;
  margin: 0;
  min-width: 0;
}
"
);

/// Callbacks wired from toast widgets back to the daemon.
#[derive(Clone)]
pub struct Callbacks {
    /// User dismissed toast `id` (close button, right-click, or left-click without default action).
    pub on_dismiss: Rc<dyn Fn(u32)>,
    /// User invoked `action_key` on toast `id`.
    pub on_action: Rc<dyn Fn(u32, String)>,
    /// Pointer entered (`true`) or left (`false`) toast `id` — pauses/resumes expiry timer.
    pub on_hover: Rc<dyn Fn(u32, bool)>,
}

/// Overlay layer window holding the visible stack of notification toast cards.
pub struct ToastStack {
    window: gtk::Window,
    container: gtk::Box,
    callbacks: Callbacks,
}

impl ToastStack {
    /// Create the hidden overlay toast window on `display`, anchored at `position`.
    #[must_use]
    pub fn new(display: &gtk::gdk::Display, position: AnchorPosition, callbacks: Callbacks) -> Self {
        theming::install(display, "notifications", CSS, theming::APPLICATION);
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(STACK_SPACING)
            .css_classes(["notif-stack"])
            .build();
        let window = gtk::Window::builder().title("NeoDesk Notifications").decorated(false).child(&container).build();
        window.add_css_class(NAMESPACE);
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::None);
        apply_anchor(&window, position);
        Self { window, container, callbacks }
    }

    /// Re-anchor the toast window to a new screen corner/edge.
    pub fn set_position(&self, position: AnchorPosition) {
        apply_anchor(&self.window, position);
    }

    /// Replace the visible stack with `active` notifications (hiding the surface when empty).
    pub fn render(&self, active: &[Notification]) {
        while let Some(child) = self.container.first_child() {
            self.container.remove(&child);
        }
        if active.is_empty() {
            self.window.set_visible(false);
            return;
        }
        for note in active {
            self.container.append(&self.build_card(note));
        }
        self.window.set_default_size(CARD_WIDTH, 1);
        self.window.set_visible(true);
    }

    /// The underlying layer-shell window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    fn build_card(&self, note: &Notification) -> gtk::Box {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .width_request(CARD_WIDTH)
            .css_classes(["panel", "notif-card"])
            .build();
        if note.urgency == Urgency::Critical {
            card.add_css_class("critical");
        }
        card.update_property(&[gtk::accessible::Property::Label(&accessible_label(note))]);

        if !note.suppress_icon()
            && let Some(icon) = build_icon(note)
        {
            icon.add_css_class("notif-icon");
            icon.set_valign(gtk::Align::Start);
            card.append(&icon);
        }

        let content =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(BODY_SPACING).hexpand(true).build();

        // Top row: summary (or app name above summary) + dismiss button.
        let header = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(HEADER_SPACING).build();
        let titles = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        if !note.app_name.is_empty() {
            let app_label = gtk::Label::builder()
                .label(&note.app_name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(1)
                .css_classes(["notif-app"])
                .build();
            titles.append(&app_label);
        }
        let summary_text = if note.summary.is_empty() { &note.app_name } else { &note.summary };
        let summary = gtk::Label::builder()
            .label(summary_text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(SUMMARY_MAX_LINES)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(1)
            .css_classes(["notif-summary"])
            .build();
        titles.append(&summary);
        header.append(&titles);

        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .valign(gtk::Align::Start)
            .css_classes(["notif-close"])
            .build();
        close.update_property(&[gtk::accessible::Property::Label("Dismiss notification")]);
        let id = note.id;
        let on_dismiss = Rc::clone(&self.callbacks.on_dismiss);
        close.connect_clicked(move |_| on_dismiss(id));
        header.append(&close);
        content.append(&header);

        if !note.body.is_empty() {
            let body = gtk::Label::builder()
                .label(&note.body)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(BODY_MAX_LINES)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(1)
                .css_classes(["notif-body"])
                .build();
            content.append(&body);
        }

        if let Some(progress) = note.progress {
            let bar = gtk::ProgressBar::builder()
                .fraction(f64::from(progress.clamp(0, 100)) / 100.0)
                .margin_top(PROGRESS_MARGIN_TOP)
                .build();
            content.append(&bar);
        }

        let buttons: Vec<_> = note.button_actions().collect();
        if !buttons.is_empty() {
            let flow = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .homogeneous(false)
                .row_spacing(ACTIONS_SPACING as u32)
                .column_spacing(ACTIONS_SPACING as u32)
                .max_children_per_line(3)
                .margin_top(ACTIONS_MARGIN_TOP)
                .css_classes(["notif-actions"])
                .build();
            for action in buttons {
                let button = gtk::Button::builder().label(&action.label).css_classes(["notif-action"]).build();
                let key = action.key.clone();
                let on_action = Rc::clone(&self.callbacks.on_action);
                button.connect_clicked(move |_| on_action(id, key.clone()));
                flow.append(&button);
            }
            content.append(&flow);
        }

        card.append(&content);
        self.attach_card_controllers(&card, note.id, note.has_default_action());
        card
    }

    fn attach_card_controllers(&self, card: &gtk::Box, id: u32, has_default: bool) {
        // Clicks on the card itself: left-click triggers "default" action (or dismisses); right-click dismisses.
        let on_action = Rc::clone(&self.callbacks.on_action);
        let on_dismiss = Rc::clone(&self.callbacks.on_dismiss);
        let click = gtk::GestureClick::builder().button(0).build();
        let card_ref = card.downgrade();
        click.connect_released(move |gesture, _, x, y| {
            // Do not intercept clicks that landed on an action button or the close button.
            if let Some(widget) = card_ref.upgrade()
                && let Some(picked) = widget.pick(x, y, gtk::PickFlags::DEFAULT)
                && has_button_ancestor(&picked)
            {
                return;
            }
            match gesture.current_button() {
                LEFT_BUTTON if has_default => on_action(id, "default".to_owned()),
                LEFT_BUTTON | RIGHT_BUTTON => on_dismiss(id),
                _ => {}
            }
        });
        card.add_controller(click);

        // Hover pauses expiry; leave resumes it.
        let motion = gtk::EventControllerMotion::new();
        let on_enter = Rc::clone(&self.callbacks.on_hover);
        motion.connect_enter(move |_, _, _| on_enter(id, true));
        let on_leave = Rc::clone(&self.callbacks.on_hover);
        motion.connect_leave(move |_| on_leave(id, false));
        card.add_controller(motion);
    }
}

fn has_button_ancestor(widget: &gtk::Widget) -> bool {
    let mut cur = Some(widget.clone());
    while let Some(w) = cur {
        if w.is::<gtk::Button>() {
            return true;
        }
        cur = w.parent();
    }
    false
}

fn accessible_label(note: &Notification) -> String {
    if note.app_name.is_empty() {
        note.summary.clone()
    } else if note.summary.is_empty() {
        note.app_name.clone()
    } else {
        format!("{}: {}", note.app_name, note.summary)
    }
}

fn apply_anchor(window: &gtk::Window, position: AnchorPosition) {
    let (edges, margins): (&[Edge], &[(Edge, i32)]) = match position {
        AnchorPosition::TopRight => (&[Edge::Top, Edge::Right], &[(Edge::Top, MARGIN), (Edge::Right, MARGIN)]),
        AnchorPosition::TopCenter => (&[Edge::Top], &[(Edge::Top, MARGIN)]),
        AnchorPosition::TopLeft => (&[Edge::Top, Edge::Left], &[(Edge::Top, MARGIN), (Edge::Left, MARGIN)]),
        AnchorPosition::BottomRight => (&[Edge::Bottom, Edge::Right], &[(Edge::Bottom, MARGIN), (Edge::Right, MARGIN)]),
        AnchorPosition::BottomCenter => (&[Edge::Bottom], &[(Edge::Bottom, MARGIN)]),
        AnchorPosition::BottomLeft => (&[Edge::Bottom, Edge::Left], &[(Edge::Bottom, MARGIN), (Edge::Left, MARGIN)]),
    };
    layer::anchor(window, edges, margins);
}

fn build_icon(note: &Notification) -> Option<gtk::Image> {
    if let Some(raw) = &note.image_data
        && let Some(texture) = texture_from_image_data(raw)
    {
        let image = gtk::Image::from_paintable(Some(&texture));
        image.set_pixel_size(ICON_SIZE_PX);
        return Some(image);
    }
    for candidate in
        [note.image_path.as_deref(), Some(note.app_icon.as_str()), note.desktop_entry.as_deref()].into_iter().flatten()
    {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path_str = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        if path_str.starts_with('/') {
            let path = Path::new(path_str);
            if path.is_file() {
                let image = gtk::Image::from_file(path);
                image.set_pixel_size(ICON_SIZE_PX);
                return Some(image);
            }
            continue;
        }
        if !trimmed.ends_with("-symbolic")
            && let Some(display) = gtk::gdk::Display::default()
        {
            let theme = gtk::IconTheme::for_display(&display);
            if theme.has_icon(trimmed) {
                let paintable = theme.lookup_icon(
                    trimmed,
                    &[],
                    64,
                    1,
                    gtk::TextDirection::None,
                    gtk::IconLookupFlags::FORCE_REGULAR,
                );
                let image = gtk::Image::from_paintable(Some(&paintable));
                image.set_pixel_size(ICON_SIZE_PX);
                return Some(image);
            }
        }
        let image = gtk::Image::from_icon_name(trimmed);
        image.set_pixel_size(ICON_SIZE_PX);
        return Some(image);
    }
    None
}

fn texture_from_image_data(img: &ImageData) -> Option<gtk::gdk::MemoryTexture> {
    let format = if img.has_alpha { gtk::gdk::MemoryFormat::R8g8b8a8 } else { gtk::gdk::MemoryFormat::R8g8b8 };
    let stride = usize::try_from(img.rowstride).ok()?;
    let bytes = glib::Bytes::from(&img.data);
    Some(gtk::gdk::MemoryTexture::new(img.width, img.height, format, &bytes, stride))
}
