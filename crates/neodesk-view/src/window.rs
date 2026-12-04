// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native GTK 4 Image Viewer window (`neodesk-view`).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;

use futures_channel::mpsc as async_mpsc;
use futures_util::StreamExt;
use gdk_pixbuf::{Pixbuf, PixbufRotation};
use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, launching, paths};

use crate::folder;
use crate::picture::ZoomPicture;
use crate::zoom;

const CSS: &str = r#"
window.viewer { background: #0d0809; color: #e0bfb8; }
window.viewer headerbar { background: linear-gradient(170deg, #2b1a1e 0%, #160d10 100%); color: #e0bfb8;
                          border-bottom: 1px solid rgba(183, 110, 121, 0.30); box-shadow: none; min-height: 46px; }
window.viewer headerbar:backdrop { background: linear-gradient(170deg, #22151a 0%, #140c0f 100%); }
.viewer-title { font-weight: bold; color: #f0d4cf; }
.viewer-subtitle { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.viewer headerbar button { background: transparent; color: #e0bfb8; border: 1px solid transparent;
                                 border-radius: 8px; box-shadow: none; min-height: 30px; min-width: 30px; }
window.viewer headerbar button:hover { background: rgba(224, 191, 184, 0.10); border-color: rgba(224, 191, 184, 0.20); }
window.viewer headerbar button:active, window.viewer headerbar button:checked { background: rgba(183, 110, 121, 0.45); }
window.viewer headerbar button:disabled { color: rgba(224, 191, 184, 0.30); }
window.viewer headerbar button.edit { background: #b76e79; color: #1a0f12; font-weight: bold; padding: 0 12px;
                                      border-color: #b76e79; }
window.viewer headerbar button.edit:hover { background: #c98591; }
window.viewer headerbar button.edit label { color: #1a0f12; }
window.viewer headerbar windowcontrols button { min-width: 26px; min-height: 26px; padding: 0; }
.zoom-label { font-size: 9pt; color: rgba(224, 191, 184, 0.7); min-width: 44px; font-feature-settings: "tnum"; }
.canvas { background: #0d0809; }
.message { color: rgba(224, 191, 184, 0.6); font-size: 12pt; }
scrollbar { background: transparent; }
scrollbar slider { background: rgba(224, 191, 184, 0.35); border-radius: 4px; min-width: 6px; min-height: 6px; }
"#;

const DEFAULT_WIDTH: i32 = 1100;
const DEFAULT_HEIGHT: i32 = 760;
const TITLE_MAX_CHARS: i32 = 40;
const BUTTON_SPACING: i32 = 6;
const MESSAGE_WIDTH_CHARS: i32 = 60;
const EDITOR_APP: &str = "gimp.desktop";
const EDITOR_FALLBACK_ICON: &str = "applications-graphics-symbolic";
const CANNOT_SHOW: &str = "Cannot show this image";
const QUARTER_TURN: i32 = 90;
const FULL_TURN: i32 = 360;
const DOUBLE_CLICK: i32 = 2;
const IMAGE_PAGE: &str = "image";
const MESSAGE_PAGE: &str = "message";

/// Work item handed to the single-worker image decoding thread.
struct DecodeJob {
    token: u64,
    path: PathBuf,
    rotation: i32,
}

/// Raw decoded pixel buffer (`Send`-safe) turned into a `gdk::MemoryTexture` on the main thread.
struct DecodedPixels {
    width: i32,
    height: i32,
    has_alpha: bool,
    stride: usize,
    bytes: glib::Bytes,
    orig_width: i32,
    orig_height: i32,
}

/// Decoded output returned from the worker thread back to the GLib main loop.
struct Decoded {
    token: u64,
    result: Result<DecodedPixels, String>,
}

/// One Image Viewer window showing images from a folder.
pub struct ViewerWindow {
    /// Underlying GTK application window.
    pub window: gtk::ApplicationWindow,
    title: gtk::Label,
    subtitle: gtk::Label,
    zoom_label: gtk::Label,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    picture: ZoomPicture,
    scroller: gtk::ScrolledWindow,
    message: gtk::Label,
    stack: gtk::Stack,
    path: RefCell<PathBuf>,
    images: RefCell<Vec<PathBuf>>,
    index: Cell<usize>,
    has_image: Cell<bool>,
    rotation: Cell<i32>,
    token: Arc<AtomicU64>,
    worker: RefCell<Option<mpsc::Sender<DecodeJob>>>,
    pointer: Cell<Option<(f64, f64)>>,
    travel: RefCell<zoom::Travel>,
    me: RefCell<Weak<ViewerWindow>>,
}

/// Install the viewer CSS (recoloured for the active NeoDesk theme) and dark GTK colour scheme on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
    let styled = theme_model::builtin(&theme_name)
        .ok()
        .and_then(|theme| recolour::recolour(CSS, &theme).ok())
        .unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&styled);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(gtk::InterfaceColorScheme::Dark);
}

fn pixels_of(orig: &Pixbuf, turned: &Pixbuf) -> DecodedPixels {
    DecodedPixels {
        width: turned.width(),
        height: turned.height(),
        has_alpha: turned.has_alpha(),
        stride: usize::try_from(turned.rowstride()).unwrap_or(0),
        bytes: turned.read_pixel_bytes(),
        orig_width: orig.width(),
        orig_height: orig.height(),
    }
}

fn texture_for(pixels: &DecodedPixels) -> gdk::MemoryTexture {
    let format = if pixels.has_alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
    gdk::MemoryTexture::new(pixels.width, pixels.height, format, &pixels.bytes, pixels.stride)
}

fn rotate_pixbuf(pixbuf: &Pixbuf, rotation: i32) -> Result<Pixbuf, String> {
    let angle = match rotation.rem_euclid(FULL_TURN) {
        90 => PixbufRotation::Clockwise,
        180 => PixbufRotation::Upsidedown,
        270 => PixbufRotation::Counterclockwise,
        _ => return Ok(pixbuf.clone()),
    };
    pixbuf.rotate_simple(angle).ok_or_else(|| "could not rotate image".to_owned())
}

fn decode_from_file(path: &Path) -> Result<Pixbuf, String> {
    let raw = Pixbuf::from_file(path).map_err(|err| err.message().to_string())?;
    Ok(raw.apply_embedded_orientation().unwrap_or(raw))
}

fn editor_icon() -> String {
    gio_unix::DesktopAppInfo::new(EDITOR_APP)
        .and_then(|info| info.icon())
        .and_then(|icon| IconExt::to_string(&icon))
        .map_or_else(|| EDITOR_FALLBACK_ICON.to_owned(), |s| s.to_string())
}

fn header_button(icon: &str, tooltip: &str, label: Option<&str>) -> gtk::Button {
    let button = gtk::Button::builder().tooltip_text(tooltip).focusable(false).build();
    if let Some(text) = label {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, BUTTON_SPACING);
        content.append(&gtk::Image::from_icon_name(icon));
        content.append(&gtk::Label::new(Some(text)));
        button.set_child(Some(&content));
    } else {
        button.set_icon_name(icon);
        button.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    }
    button
}

struct HeaderBarWidgets {
    bar: gtk::HeaderBar,
    title: gtk::Label,
    subtitle: gtk::Label,
    zoom_label: gtk::Label,
    prev_button: gtk::Button,
    next_button: gtk::Button,
    rot_left: gtk::Button,
    rot_right: gtk::Button,
    edit: gtk::Button,
    reveal: gtk::Button,
    fullscreen: gtk::Button,
    zoom_in: gtk::Button,
    zoom_out: gtk::Button,
    fit: gtk::Button,
}

fn build_header() -> HeaderBarWidgets {
    let bar = gtk::HeaderBar::new();
    let title = gtk::Label::builder().ellipsize(pango::EllipsizeMode::End).max_width_chars(TITLE_MAX_CHARS).build();
    title.add_css_class("viewer-title");
    let subtitle = gtk::Label::new(None);
    subtitle.add_css_class("viewer-subtitle");
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 0);
    titles.set_valign(gtk::Align::Center);
    titles.append(&title);
    titles.append(&subtitle);
    bar.set_title_widget(Some(&titles));

    let prev_button = header_button("go-previous-symbolic", "Previous image (\u{2190})", None);
    let next_button = header_button("go-next-symbolic", "Next image (\u{2192})", None);
    let rot_left = header_button("object-rotate-left-symbolic", "Rotate left (Shift+R)", None);
    let rot_right = header_button("object-rotate-right-symbolic", "Rotate right (R)", None);
    bar.pack_start(&prev_button);
    bar.pack_start(&next_button);
    bar.pack_start(&rot_left);
    bar.pack_start(&rot_right);

    let edit = header_button(&editor_icon(), "Edit in GIMP (E)", Some("Edit in GIMP"));
    edit.add_css_class("edit");
    let reveal = header_button("folder-open-symbolic", "Show in folder (Ctrl+Enter)", None);
    let fullscreen = header_button("view-fullscreen-symbolic", "Full screen (F11)", None);
    let zoom_in = header_button("zoom-in-symbolic", "Zoom in (+)", None);
    let zoom_label = gtk::Label::new(None);
    zoom_label.add_css_class("zoom-label");
    let zoom_out = header_button("zoom-out-symbolic", "Zoom out (\u{2212})", None);
    let fit = header_button("zoom-fit-best-symbolic", "Fit / actual size (F)", None);

    bar.pack_end(&edit);
    bar.pack_end(&reveal);
    bar.pack_end(&fullscreen);
    bar.pack_end(&zoom_in);
    bar.pack_end(&zoom_label);
    bar.pack_end(&zoom_out);
    bar.pack_end(&fit);

    HeaderBarWidgets {
        bar,
        title,
        subtitle,
        zoom_label,
        prev_button,
        next_button,
        rot_left,
        rot_right,
        edit,
        reveal,
        fullscreen,
        zoom_in,
        zoom_out,
        fit,
    }
}

impl ViewerWindow {
    /// Build and present a viewer window for `path`.
    pub fn open(app: &gtk::Application, path: &Path) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class("viewer");

        let header = build_header();
        window.set_titlebar(Some(&header.bar));

        let weak_slot: Rc<RefCell<Weak<Self>>> = Rc::default();
        let resize_ref = Rc::clone(&weak_slot);
        let picture = ZoomPicture::new(move || {
            if let Some(this) = resize_ref.borrow().upgrade() {
                this.update_zoom_label();
            }
        });
        let scroller = gtk::ScrolledWindow::builder().child(&picture).build();
        scroller.add_css_class("canvas");

        let message = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .max_width_chars(MESSAGE_WIDTH_CHARS)
            .build();
        message.add_css_class("message");

        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some(IMAGE_PAGE));
        stack.add_named(&message, Some(MESSAGE_PAGE));
        window.set_child(Some(&stack));

        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let token = Arc::new(AtomicU64::new(0));

        let this = Rc::new(Self {
            window,
            title: header.title,
            subtitle: header.subtitle,
            zoom_label: header.zoom_label,
            prev_button: header.prev_button,
            next_button: header.next_button,
            picture,
            scroller,
            message,
            stack,
            path: RefCell::new(abs.clone()),
            images: RefCell::new(vec![abs.clone()]),
            index: Cell::new(0),
            has_image: Cell::new(false),
            rotation: Cell::new(0),
            token,
            worker: RefCell::default(),
            pointer: Cell::new(None),
            travel: RefCell::default(),
            me: RefCell::default(),
        });
        this.me.replace(Rc::downgrade(&this));
        weak_slot.replace(Rc::downgrade(&this));

        this.spawn_worker();
        this.wire_buttons(
            &header.rot_left,
            &header.rot_right,
            &header.edit,
            &header.reveal,
            &header.fullscreen,
            &header.zoom_in,
            &header.zoom_out,
            &header.fit,
        );
        this.wire_controllers();
        this.open_path(&abs);
        this.window.present();
        this
    }

    fn spawn_worker(self: &Rc<Self>) {
        let (tx, rx) = mpsc::channel::<DecodeJob>();
        let token = Arc::clone(&self.token);
        let (res_tx, mut res_rx) = async_mpsc::unbounded::<Decoded>();

        let _ = thread::Builder::new().name("neodesk-view-decoder".to_owned()).spawn(move || {
            let mut cached: Option<(PathBuf, Pixbuf)> = None;
            for job in rx {
                if job.token != token.load(Ordering::Relaxed) {
                    continue;
                }
                let result = match &cached {
                    Some((cached_path, pb)) if *cached_path == job.path => {
                        rotate_pixbuf(pb, job.rotation).map(|turned| pixels_of(pb, &turned))
                    }
                    _ => decode_from_file(&job.path).and_then(|pb| {
                        let turned = rotate_pixbuf(&pb, job.rotation)?;
                        let pixels = pixels_of(&pb, &turned);
                        cached = Some((job.path.clone(), pb));
                        Ok(pixels)
                    }),
                };
                if res_tx.unbounded_send(Decoded { token: job.token, result }).is_err() {
                    break;
                }
            }
        });

        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            while let Some(decoded) = res_rx.next().await {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                this.on_decoded(decoded);
            }
        });

        self.worker.replace(Some(tx));
    }

    #[allow(clippy::too_many_arguments)] // wires the fixed header button set
    fn wire_buttons(
        self: &Rc<Self>,
        rot_left: &gtk::Button,
        rot_right: &gtk::Button,
        edit: &gtk::Button,
        reveal: &gtk::Button,
        fullscreen: &gtk::Button,
        zoom_in: &gtk::Button,
        zoom_out: &gtk::Button,
        fit: &gtk::Button,
    ) {
        let bind = |btn: &gtk::Button, f: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            btn.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            });
        };
        bind(&self.prev_button, |w| w.step(-1));
        bind(&self.next_button, |w| w.step(1));
        bind(rot_left, |w| w.rotate(-QUARTER_TURN));
        bind(rot_right, |w| w.rotate(QUARTER_TURN));
        bind(edit, |w| w.edit());
        bind(reveal, |w| w.reveal());
        bind(fullscreen, |w| w.toggle_fullscreen());
        bind(zoom_in, |w| w.zoom_by(zoom::ZOOM_STEP, None));
        bind(zoom_out, |w| w.zoom_by(1.0 / zoom::ZOOM_STEP, None));
        bind(fit, |w| w.toggle_fit());
    }

    fn wire_controllers(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            if this.on_key_pressed(key, state) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(this) = weak.upgrade() {
                this.pointer.set(Some((x, y)));
            }
        });
        self.scroller.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = Rc::downgrade(self);
        scroll.connect_scroll(move |ctrl, _dx, dy| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            let wheel = ctrl.unit() == gdk::ScrollUnit::Wheel;
            let ctrl_down = ctrl.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
            if this.on_scrolled(dy, wheel, ctrl_down) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        let weak = Rc::downgrade(self);
        scroll.connect_scroll_end(move |_| {
            if let Some(this) = weak.upgrade() {
                this.travel.borrow_mut().reset();
            }
        });
        self.scroller.add_controller(scroll);

        let pinch = gtk::GestureZoom::new();
        let pinch_start = Rc::new(Cell::new(zoom::ACTUAL_SIZE));
        let (weak, ps) = (Rc::downgrade(self), Rc::clone(&pinch_start));
        pinch.connect_begin(move |_, _| {
            if let Some(this) = weak.upgrade() {
                ps.set(this.current_zoom());
            }
        });
        let (weak, ps) = (Rc::downgrade(self), Rc::clone(&pinch_start));
        pinch.connect_scale_changed(move |_, scale| {
            if let Some(this) = weak.upgrade() {
                this.set_zoom(ps.get() * scale, this.pointer.get());
            }
        });
        self.scroller.add_controller(pinch);

        let drag = gtk::GestureDrag::new();
        let origin = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
        let (weak, orig) = (Rc::downgrade(self), Rc::clone(&origin));
        drag.connect_drag_begin(move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                orig.set((this.scroller.hadjustment().value(), this.scroller.vadjustment().value()));
            }
        });
        let (weak, orig) = (Rc::downgrade(self), Rc::clone(&origin));
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(this) = weak.upgrade()
                && this.picture.zoom().is_some()
            {
                let (ox, oy) = orig.get();
                this.scroller.hadjustment().set_value(ox - dx);
                this.scroller.vadjustment().set_value(oy - dy);
            }
        });
        self.scroller.add_controller(drag);

        let double = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        double.connect_pressed(move |_, presses, _, _| {
            if presses == DOUBLE_CLICK
                && let Some(this) = weak.upgrade()
            {
                this.toggle_fit();
            }
        });
        self.scroller.add_controller(double);

        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            keep.worker.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }

    fn open_path(&self, path: &Path) {
        let images = folder::folder_images(path);
        let index = images.iter().position(|p| p == path).unwrap_or(0);
        self.path.replace(path.to_path_buf());
        self.images.replace(images);
        self.index.set(index);
        self.load_current();
    }

    fn load_current(&self) {
        let path = self.path.borrow().clone();
        let name =
            path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        self.title.set_text(&name);
        self.window.set_title(Some(&name));
        let count = self.images.borrow().len();
        let idx = self.index.get();
        self.prev_button.set_sensitive(idx > 0);
        self.next_button.set_sensitive(idx + 1 < count);
        self.rotation.set(0);
        self.submit_decode(path);
    }

    fn submit_decode(&self, path: PathBuf) {
        let next_token = self.token.fetch_add(1, Ordering::Relaxed) + 1;
        let job = DecodeJob { token: next_token, path, rotation: self.rotation.get() };
        if let Some(tx) = self.worker.borrow().as_ref() {
            let _ = tx.send(job);
        }
    }

    fn on_decoded(&self, decoded: Decoded) {
        if decoded.token != self.token.load(Ordering::Relaxed) {
            return;
        }
        let count = self.images.borrow().len();
        let idx = self.index.get() + 1;
        match decoded.result {
            Err(err) => {
                self.has_image.set(false);
                self.message.set_text(&format!("{CANNOT_SHOW}\n{err}"));
                self.stack.set_visible_child_name(MESSAGE_PAGE);
                self.subtitle.set_text(&format!("{idx} of {count}"));
            }
            Ok(pixels) => {
                let texture = texture_for(&pixels);
                self.has_image.set(true);
                self.stack.set_visible_child_name(IMAGE_PAGE);
                self.picture.set_paintable(Some(&texture));
                self.subtitle.set_text(&format!(
                    "{idx} of {count}  \u{00b7}  {} \u{00d7} {}",
                    pixels.orig_width, pixels.orig_height
                ));
                self.fit();
            }
        }
    }

    fn step(&self, delta: isize) {
        let count = self.images.borrow().len();
        let next = folder::stepped(self.index.get(), delta, count);
        if next != self.index.get() {
            let path = self.images.borrow()[next].clone();
            self.index.set(next);
            self.path.replace(path);
            self.load_current();
        }
    }

    fn jump(&self, index: usize) {
        let current = isize::try_from(self.index.get()).unwrap_or(0);
        let target = isize::try_from(index).unwrap_or(0);
        self.step(target - current);
    }

    fn rotate(&self, degrees: i32) {
        if !self.has_image.get() {
            return;
        }
        let next = (self.rotation.get() + degrees).rem_euclid(FULL_TURN);
        self.rotation.set(next);
        let current_path = self.path.borrow().clone();
        self.submit_decode(current_path);
    }

    fn fit(&self) {
        self.picture.set_zoom(None);
        self.scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
        self.update_zoom_label();
    }

    fn current_zoom(&self) -> f64 {
        let Some(paintable) = self.picture.paintable() else {
            return zoom::ACTUAL_SIZE;
        };
        if let Some(scale) = self.picture.zoom() {
            return scale;
        }
        zoom::fitted(
            (self.picture.width(), self.picture.height()),
            (paintable.intrinsic_width(), paintable.intrinsic_height()),
        )
    }

    fn set_zoom(&self, wanted: f64, anchor: Option<(f64, f64)>) {
        if self.picture.paintable().is_none() {
            return;
        }
        let old = self.current_zoom();
        let new = zoom::clamped(wanted);
        let hadj = self.scroller.hadjustment();
        let vadj = self.scroller.vadjustment();
        let (ax, ay) =
            anchor.unwrap_or((f64::from(self.scroller.width()) / 2.0, f64::from(self.scroller.height()) / 2.0));
        let x = zoom::anchored_offset(hadj.value(), ax, old, new);
        let y = zoom::anchored_offset(vadj.value(), ay, old, new);
        self.picture.set_zoom(Some(new));
        self.scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        let weak = self.me.borrow().clone();
        glib::idle_add_local_once(move || {
            hadj.set_value(x);
            vadj.set_value(y);
            if let Some(this) = weak.upgrade() {
                this.update_zoom_label();
            }
        });
    }

    fn zoom_by(&self, factor: f64, anchor: Option<(f64, f64)>) {
        self.set_zoom(self.current_zoom() * factor, anchor);
    }

    fn toggle_fit(&self) {
        if zoom::toggles_to_actual(self.picture.zoom(), self.current_zoom()) {
            self.set_zoom(zoom::ACTUAL_SIZE, None);
        } else {
            self.fit();
        }
    }

    fn update_zoom_label(&self) {
        let text = zoom::label(self.current_zoom());
        if self.zoom_label.text() != text {
            self.zoom_label.set_text(&text);
        }
    }

    fn edit(&self) {
        let Some(info) = gio_unix::DesktopAppInfo::new(EDITOR_APP) else {
            glib::g_warning!("neodesk-view", "GIMP ({EDITOR_APP}) is not installed");
            return;
        };
        let Some(desktop_file) = info.filename() else { return };
        let path_str = self.path.borrow().to_string_lossy().into_owned();
        let mut run = |argv: &[String]| launching::spawn::<std::collections::hash_map::RandomState>(argv, None);
        let _ = launching::launch_app(&desktop_file.to_string_lossy(), &mut run, &[path_str]);
    }

    fn reveal(&self) {
        let path_str = self.path.borrow().to_string_lossy().into_owned();
        let mut run = |argv: &[String]| launching::spawn::<std::collections::hash_map::RandomState>(argv, None);
        let _ = launching::reveal(&path_str, &mut run);
    }

    fn toggle_fullscreen(&self) {
        if self.window.is_fullscreen() {
            self.window.unfullscreen();
        } else {
            self.window.fullscreen();
        }
    }

    fn on_scrolled(&self, dy: f64, wheel: bool, ctrl: bool) -> bool {
        if ctrl {
            self.zoom_by(zoom::scroll_factor(dy, wheel), self.pointer.get());
            return true;
        }
        if self.picture.zoom().is_some() {
            return false;
        }
        let steps = if wheel { zoom::wheel_step(dy) } else { self.travel.borrow_mut().scrolled(dy) };
        if steps != 0 {
            self.step(steps);
        }
        true
    }

    fn on_key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if key == gdk::Key::Escape {
            if self.window.is_fullscreen() {
                self.window.unfullscreen();
            } else {
                self.window.close();
            }
            return true;
        }
        if ctrl && matches!(key, gdk::Key::w | gdk::Key::W) {
            self.window.close();
            return true;
        }
        if ctrl && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
            self.reveal();
            return true;
        }
        if ctrl {
            return false;
        }
        match key {
            gdk::Key::Left | gdk::Key::Page_Up | gdk::Key::BackSpace => self.step(-1),
            gdk::Key::Right | gdk::Key::Page_Down | gdk::Key::space => self.step(1),
            gdk::Key::Home => self.jump(0),
            gdk::Key::End => self.jump(self.images.borrow().len().saturating_sub(1)),
            gdk::Key::f | gdk::Key::F => self.toggle_fit(),
            gdk::Key::F11 => self.toggle_fullscreen(),
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => self.zoom_by(zoom::ZOOM_STEP, None),
            gdk::Key::minus | gdk::Key::KP_Subtract => self.zoom_by(1.0 / zoom::ZOOM_STEP, None),
            gdk::Key::_0 => self.fit(),
            gdk::Key::_1 => self.set_zoom(zoom::ACTUAL_SIZE, None),
            gdk::Key::r => self.rotate(QUARTER_TURN),
            gdk::Key::R => self.rotate(if shift { -QUARTER_TURN } else { QUARTER_TURN }),
            gdk::Key::e | gdk::Key::E => self.edit(),
            _ => return false,
        }
        true
    }
}
