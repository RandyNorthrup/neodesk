// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The thumbnail that floats in the bottom-right corner after a capture, as macOS's does: a click opens the file, a
//! drag drops it into an app (a file URI), a swipe to the right discards it (the file is deleted). It goes by
//! itself after a few seconds (not while the pointer is on it) and never takes the keyboard, so the next capture is
//! never held up by it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};

use super::pixels::{self, Pixels};
use crate::switcher::thumb::ThumbPicture;
use crate::ui::{a11y, layer};

/// The layer namespace.
pub const NAMESPACE: &str = "neodesk-screenshot-thumbnail";
/// How long it floats.
pub const SHOWN_FOR: Duration = Duration::from_secs(5);
/// Its largest size, logical pixels (the picture keeps its shape inside it).
pub const MAX_WIDTH: i32 = 220;
/// Its largest height, logical pixels.
pub const MAX_HEIGHT: i32 = 150;
/// Its distance from the screen's edges.
const MARGIN: i32 = 24;
/// A swipe further right than this (logical pixels of scrolling) discards it.
const SWIPE_DISCARD: f64 = 60.0;
/// A touch swipe faster than this (logical pixels a second) to the right discards it.
const SWIPE_SPEED: f64 = 400.0;

const CSS: &str = "
window.neodesk-screenshot-thumbnail { background: transparent; }
.neodesk-screenshot-thumbnail-frame { border-radius: 12px; padding: 6px; }
.neodesk-screenshot-thumbnail-frame picture { border-radius: 7px; }
.neodesk-glass button.neodesk-screenshot-annotate-btn {
  margin-top: 6px; min-height: 24px; padding: 2px 10px; border-radius: 8px;
  font-size: 11.5px; font-weight: 600;
}
";

/// What the thumbnail asks of its owner.
pub struct Hooks {
    /// Open the file (clicked).
    pub open: Box<dyn Fn(&Path)>,
    /// Open the inline Annotate & Crop editor for a PNG screenshot.
    pub annotate: Box<dyn Fn(&Path)>,
    /// Discard the file (swiped away).
    pub discard: Box<dyn Fn(&Path)>,
}

struct Inner {
    window: gtk::Window,
    picture: ThumbPicture,
    annotate_btn: gtk::Button,
    texture: RefCell<Option<gdk::Texture>>,
    path: RefCell<Option<PathBuf>>,
    timer: RefCell<Option<glib::SourceId>>,
    hovered: Cell<bool>,
    swiped: Cell<f64>,
    hooks: RefCell<Option<Hooks>>,
    _style: gtk::CssProvider,
}

/// The floating thumbnail.
#[derive(Clone)]
pub struct Thumbnail(Rc<Inner>);

impl Thumbnail {
    /// The thumbnail's surface (hidden).
    #[must_use]
    pub fn new() -> Self {
        let style = crate::ui::style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let window = gtk::Window::builder().title("Screenshot thumbnail").decorated(false).build();
        window.add_css_class("neodesk-surface");
        window.add_css_class(NAMESPACE);
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::None);
        layer::anchor(&window, &[Edge::Right, Edge::Bottom], &[(Edge::Right, MARGIN), (Edge::Bottom, MARGIN)]);
        let picture = ThumbPicture::new(MAX_WIDTH, MAX_HEIGHT); // exactly its picture's size, set when it shows
        let i18n = neodesk_core::i18n::current_strings();
        let annotate_btn = gtk::Button::builder()
            .label(i18n.screenshot_annotate)
            .focusable(false)
            .can_focus(false)
            .css_classes(["neodesk-screenshot-annotate-btn"])
            .build();
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("neodesk-glass");
        frame.add_css_class("neodesk-screenshot-thumbnail-frame");
        frame.append(&picture);
        frame.append(&annotate_btn);
        // a button for assistive technology: activating it opens the file
        frame.set_accessible_role(gtk::AccessibleRole::Button);
        window.set_child(Some(&frame));
        let thumbnail = Self(Rc::new(Inner {
            window,
            picture,
            annotate_btn: annotate_btn.clone(),
            texture: RefCell::new(None),
            path: RefCell::new(None),
            timer: RefCell::new(None),
            hovered: Cell::new(false),
            swiped: Cell::new(0.0),
            hooks: RefCell::new(None),
            _style: style,
        }));
        let weak_ann = Rc::downgrade(&thumbnail.0);
        annotate_btn.connect_clicked(move |_| {
            if let Some(inner) = weak_ann.upgrade() {
                Self(inner).annotate();
            }
        });
        thumbnail.wire(&frame);
        thumbnail
    }

    /// Who opens and discards.
    pub fn set_hooks(&self, hooks: Hooks) {
        self.0.hooks.replace(Some(hooks));
    }

    /// The surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.0.window
    }

    /// Whether it is showing.
    #[must_use]
    pub fn is_shown(&self) -> bool {
        self.0.window.is_visible()
    }

    /// Make the surface now, so the first capture does not wait for it.
    pub fn prepare(&self) {
        WidgetExt::realize(&self.0.window);
    }

    fn wire(&self, frame: &gtk::Box) {
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        let weak = Rc::downgrade(&self.0);
        click.connect_released(move |gesture, presses, _, _| {
            if presses == 1
                && let Some(inner) = weak.upgrade()
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                Self(inner).open();
            }
        });
        self.0.picture.add_controller(click);
        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::COPY);
        let weak = Rc::downgrade(&self.0);
        drag.connect_prepare(move |source, _, _| {
            let inner = weak.upgrade()?;
            let path = inner.path.borrow().clone()?;
            if let Some(texture) = inner.texture.borrow().as_ref() {
                source.set_icon(Some(texture), 0, 0);
            }
            let files = gdk::FileList::from_array(&[gio::File::for_path(&path)]);
            Some(gdk::ContentProvider::for_value(&files.to_value()))
        });
        let weak = Rc::downgrade(&self.0);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(inner) = weak.upgrade() {
                Self(inner).hide(); // dropped into an app: it has done its job
            }
        });
        self.0.picture.add_controller(drag);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::HORIZONTAL);
        let weak = Rc::downgrade(&self.0);
        scroll.connect_scroll(move |_, dx, _| {
            let Some(inner) = weak.upgrade() else { return glib::Propagation::Proceed };
            inner.swiped.set((inner.swiped.get() + dx).max(0.0));
            if inner.swiped.get() >= SWIPE_DISCARD {
                Self(inner).discard();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(&self.0);
        scroll.connect_scroll_end(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.swiped.set(0.0); // a swipe that stopped short: it stays
            }
        });
        frame.add_controller(scroll);
        let swipe = gtk::GestureSwipe::new();
        swipe.set_touch_only(true);
        let weak = Rc::downgrade(&self.0);
        swipe.connect_swipe(move |_, vx, vy| {
            if vx > SWIPE_SPEED
                && vx.abs() > vy.abs()
                && let Some(inner) = weak.upgrade()
            {
                Self(inner).discard();
            }
        });
        frame.add_controller(swipe);
        let hover = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(&self.0);
        hover.connect_enter(move |_, _, _| {
            if let Some(inner) = weak.upgrade() {
                inner.hovered.set(true);
                Self(inner).stop_timer();
            }
        });
        let weak = Rc::downgrade(&self.0);
        hover.connect_leave(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.hovered.set(false);
                Self(inner).start_timer();
            }
        });
        frame.add_controller(hover);
    }

    /// Float `picture` (already small) for `path` on `monitor`, replacing any thumbnail shown.
    pub fn show(&self, picture: &Pixels, path: &Path, monitor: Option<&gdk::Monitor>) {
        let texture = texture_of(picture);
        let scale = monitor.map_or(1.0, gdk::Monitor::scale);
        let (width, height) = fit(picture.width, picture.height, scale);
        self.0.picture.set_paintable(texture.as_ref());
        self.0.picture.set_size(width, height);
        self.0.texture.replace(texture);
        let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
        if let Some(frame) = self.0.window.child() {
            a11y::name(
                &frame,
                &format!("{name}: open"),
                Some("Drag it into an app; swipe it to the right to delete it"),
            );
        }
        let is_png = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
        self.0.annotate_btn.set_visible(is_png);
        self.0.path.replace(Some(path.to_path_buf()));
        self.0.swiped.set(0.0);
        layer::set_monitor(&self.0.window, monitor);
        self.0.window.present();
        if !self.0.hovered.get() {
            self.start_timer();
        }
    }

    fn start_timer(&self) {
        self.stop_timer();
        if !self.is_shown() {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        let id = glib::timeout_add_local_once(SHOWN_FOR, move || {
            if let Some(inner) = weak.upgrade() {
                inner.timer.replace(None);
                Self(inner).hide();
            }
        });
        self.0.timer.replace(Some(id));
    }

    fn stop_timer(&self) {
        if let Some(id) = self.0.timer.take() {
            id.remove();
        }
    }

    /// Hide it (the file stays) and let go of its picture.
    pub fn hide(&self) {
        self.stop_timer();
        self.0.window.set_visible(false);
        self.0.picture.set_paintable(None::<&gdk::Paintable>);
        self.0.texture.replace(None);
        self.0.path.replace(None);
        self.0.hovered.set(false);
    }

    /// The file it shows.
    #[must_use]
    pub fn path(&self) -> Option<PathBuf> {
        self.0.path.borrow().clone()
    }

    fn open(&self) {
        let Some(path) = self.path() else { return };
        self.hide();
        if let Some(hooks) = self.0.hooks.borrow().as_ref() {
            (hooks.open)(&path);
        }
    }

    fn annotate(&self) {
        let Some(path) = self.path() else { return };
        self.hide();
        if let Some(hooks) = self.0.hooks.borrow().as_ref() {
            (hooks.annotate)(&path);
        }
    }

    fn discard(&self) {
        let Some(path) = self.path() else { return };
        self.hide();
        if let Some(hooks) = self.0.hooks.borrow().as_ref() {
            (hooks.discard)(&path);
        }
    }
}

impl Default for Thumbnail {
    fn default() -> Self {
        Self::new()
    }
}

/// The thumbnail's size in logical pixels for a picture of `width` by `height` device pixels at `scale`: its shape
/// within the largest size, never larger than the picture itself.
#[must_use]
pub fn fit(width: u32, height: u32, scale: f64) -> (i32, i32) {
    let (w, h) = (f64::from(width.max(1)) / scale.max(1.0), f64::from(height.max(1)) / scale.max(1.0));
    let ratio = (f64::from(MAX_WIDTH) / w).min(f64::from(MAX_HEIGHT) / h).min(1.0);
    #[allow(clippy::cast_possible_truncation)] // at most MAX_WIDTH by MAX_HEIGHT
    let size = ((w * ratio).round().max(1.0) as i32, (h * ratio).round().max(1.0) as i32);
    size
}

/// The thumbnail's picture of `picture` for an output of `scale`: its size in that output's device pixels, so it is
/// drawn sharp.
#[must_use]
pub fn picture_for(picture: &Pixels, scale: f64) -> Pixels {
    let (width, height) = fit(picture.width, picture.height, scale);
    let area = pixels::Area { x: 0.0, y: 0.0, width: f64::from(width), height: f64::from(height) };
    let (device_width, device_height) = pixels::size_at(&area, scale.max(1.0));
    pixels::resize(picture, device_width, device_height)
}

/// A texture of `picture` (BGRA).
#[must_use]
pub fn texture_of(picture: &Pixels) -> Option<gdk::Texture> {
    let (width, height) = (i32::try_from(picture.width).ok()?, i32::try_from(picture.height).ok()?);
    let stride = usize::try_from(picture.width).ok()? * pixels::BYTES;
    let bytes = glib::Bytes::from(&picture.data);
    Some(gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::B8g8r8a8, &bytes, stride).upcast())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumbnail_keeps_the_pictures_shape_within_its_largest_size() {
        assert_eq!(fit(2560, 1600, 2.0), (220, 138), "a whole screen: as wide as it may be");
        assert_eq!(fit(400, 1600, 2.0), (38, 150), "a tall picture: as high as it may be");
        assert_eq!(fit(100, 60, 1.0), (100, 60), "a small picture is not enlarged");
        assert_eq!(fit(200, 120, 2.0), (100, 60));
        let thumb = picture_for(&Pixels::transparent(2560, 1600), 2.0);
        assert_eq!((thumb.width, thumb.height), (440, 276), "its logical size in device pixels");
    }
}
