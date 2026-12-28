// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The window's backdrop (SET-APP-02, THEME-03, Q4; reports/files-spike-mica.md), Files' five
//! (`AppSystemBackdrop.GetSystemBackdropController`):
//!
//! - Mica and Mica Alt: NeoDesk's wallpaper as the desktop shows it on the window's monitor (its picture for that
//!   output and its fit), blurred once per wallpaper and monitor for all windows, cropped at the window's place on that
//!   monitor, with the luminosity blend and the tint on top. Hyprland sends no event when a window moves, so the
//!   place is asked for, and only while the window may be moving: when it is mapped, resized or activated, and for a
//!   short while after a press on its title bar. At rest nothing is polled.
//! - Acrylic and Thin Acrylic: what is behind the window, blurred by the compositor (`backdrop-filter`, which GTK
//!   hands to Hyprland through ext-background-effect), under the tint's luminosity and colour layers. The compositor
//!   blurs; a luminosity blend over its pixels cannot be drawn here, so that layer is drawn as a plain one.
//! - Solid ("None"): no backdrop, `SolidBackgroundFillColorBase`.
//!
//! Mica's tint colours are `WinUI`'s (`#202020` / `#F3F3F3`, Mica Alt `#0A0A0A` / `#DADADA`), its opacities the
//! spike's until a Windows capture or the owner's eye confirms them; Acrylic's are `WinUI`'s
//! `AcrylicBackgroundFillColorDefaultBrush` (`DesktopAcrylicController`'s default), Thin Acrylic's Files' own
//! (`SetThinAcrylicBackdropProperties`). Without a wallpaper picture (NeoDesk's plain-colour wallpaper) Mica is its
//! tint, the colour Windows' own fallback uses.

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::services::{Palette, Services};

/// The blur's radius, in logical pixels (the spike's).
const RADIUS: f32 = 60.0;
/// The blur is made on a copy this many times smaller and drawn enlarged: `RADIUS` leaves no detail finer than that,
/// and without a GPU the full size takes the processor seconds.
const SHRINK: f32 = 8.0;
/// How many blurred wallpapers are kept (one per monitor size, picture and fit; about 130 KB each at 1920x1080).
const KEPT: usize = 8;
const POLL: Duration = Duration::from_millis(16);
/// How long after a press on the title bar the place is followed (a drag ends well within it, or presses again).
const FOLLOW_FOR: Duration = Duration::from_secs(3);
const SOCKET_TIMEOUT: Duration = Duration::from_millis(200);
const SOCKET_NAME: &str = ".socket.sock";
/// The class that asks the compositor to blur what is behind the window (`style/settings.css`'s neighbour rule in
/// `explorer.css`: `backdrop-filter`).
pub const ACRYLIC_CLASS: &str = "explorer-acrylic";

/// Files' `BackdropMaterialType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backdrop {
    /// "None": no backdrop.
    Solid,
    /// Mica (`MicaKind.Base`).
    Mica,
    /// Mica Alt (`MicaKind.BaseAlt`), Files' default.
    MicaAlt,
    /// Acrylic (`DesktopAcrylicKind.Base`).
    Acrylic,
    /// Thin Acrylic (`DesktopAcrylicKind.Thin`).
    ThinAcrylic,
}

impl Backdrop {
    /// The backdrop called `name` in the config.
    #[must_use]
    pub fn named(name: &str) -> Self {
        match name {
            "solid" => Self::Solid,
            "mica" => Self::Mica,
            "acrylic" => Self::Acrylic,
            "thin-acrylic" => Self::ThinAcrylic,
            _ => Self::MicaAlt,
        }
    }

    /// Whether the compositor blurs behind it.
    #[must_use]
    pub fn is_acrylic(self) -> bool {
        matches!(self, Self::Acrylic | Self::ThinAcrylic)
    }
}

/// A material: tint colour and opacities, and what shows when there is nothing to draw it from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    tint: [f32; 3],
    tint_opacity: f32,
    luminosity_opacity: f32,
    /// What shows with no wallpaper picture, and for Solid.
    solid: f32,
    /// Drawn over the compositor's blur (Acrylic), not over the wallpaper (Mica).
    acrylic: bool,
    /// Only the solid colour (Solid).
    plain: bool,
}

fn grey(level: u8) -> f32 {
    f32::from(level) / 255.0
}

fn rgb(level: u8) -> [f32; 3] {
    [grey(level); 3]
}

/// The material of `backdrop` in `palette`.
#[must_use]
pub fn material(backdrop: Backdrop, palette: Palette) -> Material {
    let dark = palette == Palette::Dark;
    let solid = grey(if dark { 0x20 } else { 0xf3 });
    let base =
        Material { tint: rgb(0), tint_opacity: 0.0, luminosity_opacity: 1.0, solid, acrylic: false, plain: false };
    match (backdrop, dark) {
        (Backdrop::Solid, _) => Material { plain: true, ..base },
        (Backdrop::Mica, true) => Material { tint: rgb(0x20), tint_opacity: 0.8, ..base },
        (Backdrop::Mica, false) => Material { tint: rgb(0xf3), tint_opacity: 0.5, ..base },
        (Backdrop::MicaAlt, true) => Material { tint: rgb(0x0a), tint_opacity: 0.0, ..base },
        (Backdrop::MicaAlt, false) => Material { tint: rgb(0xda), tint_opacity: 0.5, ..base },
        (Backdrop::Acrylic, true) => {
            Material { tint: rgb(0x2c), tint_opacity: 0.15, luminosity_opacity: 0.96, acrylic: true, ..base }
        }
        (Backdrop::Acrylic, false) => {
            Material { tint: rgb(0xfc), tint_opacity: 0.0, luminosity_opacity: 0.85, acrylic: true, ..base }
        }
        (Backdrop::ThinAcrylic, true) => {
            Material { tint: rgb(0x54), tint_opacity: 0.0, luminosity_opacity: 0.64, acrylic: true, ..base }
        }
        (Backdrop::ThinAcrylic, false) => {
            Material { tint: rgb(0xd3), tint_opacity: 0.0, luminosity_opacity: 0.44, acrylic: true, ..base }
        }
    }
}

/// How the wallpaper's picture fills its monitor (`[wallpaper] fit`, as NeoDesk's wallpaper draws it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Covers the monitor, cropped (the default).
    Fill,
    /// Fits inside it, the wallpaper's colour around it ("fit").
    Contain,
    /// At its own size, centred.
    Centre,
    /// Stretched to the monitor's shape.
    Stretch,
}

impl Fit {
    fn named(name: &str) -> Self {
        match name {
            "fit" => Self::Contain,
            "centre" => Self::Centre,
            "stretch" => Self::Stretch,
            _ => Self::Fill,
        }
    }
}

/// Where a picture of `picture` pixels is drawn on a monitor of `monitor` logical pixels.
#[must_use]
pub fn placed(picture: (f32, f32), monitor: (f32, f32), fit: Fit) -> (f32, f32, f32, f32) {
    let ((w, h), (width, height)) = (picture, monitor);
    let scale = match fit {
        Fit::Fill => (width / w).max(height / h),
        Fit::Contain => (width / w).min(height / h),
        Fit::Centre => 1.0,
        Fit::Stretch => return (0.0, 0.0, width, height),
    };
    ((width - w * scale) / 2.0, (height - h * scale) / 2.0, w * scale, h * scale)
}

/// Where the window's part of the wallpaper starts: its place on the compositor's layout less its monitor's origin
/// (a window on a second monitor is at x = the first monitor's width and more).
#[must_use]
pub fn crop_origin(window_at: (f32, f32), monitor_at: (f32, f32)) -> (f32, f32) {
    (window_at.0 - monitor_at.0, window_at.1 - monitor_at.1)
}

/// What a blurred wallpaper is made from.
#[derive(Debug, Clone, PartialEq)]
struct Blur {
    /// The picture's file, and when it was last changed.
    file: (PathBuf, Option<SystemTime>),
    /// The monitor's size.
    monitor: (f32, f32),
    fit: Fit,
    /// The wallpaper's colour, around a fitted picture.
    around: Option<gdk::RGBA>,
}

/// The blurred wallpapers of all windows, the newest last: a window only makes one that no window has made before.
struct Blurred<T>(Vec<(Blur, T)>);

impl<T> Blurred<T> {
    fn get(&self, wanted: &Blur) -> Option<&T> {
        self.0.iter().find(|(made, _)| made == wanted).map(|(_, picture)| picture)
    }

    fn keep(&mut self, made: Blur, picture: T) {
        self.0.retain(|(other, _)| *other != made);
        if self.0.len() >= KEPT {
            self.0.remove(0);
        }
        self.0.push((made, picture));
    }
}

/// The size of the small copy that is blurred for `monitor`.
fn small(monitor: (f32, f32)) -> (f32, f32) {
    ((monitor.0 / SHRINK).ceil(), (monitor.1 / SHRINK).ceil())
}

mod imp {
    use super::{Blur, Blurred, Cell, Fit, Material, PathBuf, RefCell, SystemTime, gdk, graphene, gsk};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    thread_local! {
        static BLURRED: RefCell<Blurred<gdk::Texture>> = const { RefCell::new(Blurred(Vec::new())) };
    }

    #[derive(Default)]
    pub struct MicaArea {
        /// The wallpaper's file, and when it was last changed.
        pub wallpaper: RefCell<Option<(PathBuf, Option<SystemTime>)>>,
        /// The blurred wallpaper this window shows: its own, so it stays when `BLURRED` lets it go.
        pub(super) shown: RefCell<Option<(Blur, gdk::Texture)>>,
        /// The blurred wallpaper being made for this window, or whose picture could not be read.
        pub(super) asked: RefCell<Option<Blur>>,
        /// The monitor's size and its origin on the compositor's layout.
        pub monitor: Cell<(f32, f32)>,
        pub monitor_at: Cell<(f32, f32)>,
        pub position: Cell<(f32, f32)>,
        pub material: Cell<Option<Material>>,
        pub fit: Cell<Option<Fit>>,
        /// The wallpaper's colour, around a fitted picture.
        pub around: Cell<Option<gdk::RGBA>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MicaArea {
        const NAME: &'static str = "NeodeskExplorerMica";
        type Type = super::MicaArea;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for MicaArea {}

    impl MicaArea {
        /// What this window's blurred wallpaper is made from: none before its monitor is known, without a picture, or
        /// with a backdrop that does not show it.
        pub(super) fn wanted(&self) -> Option<Blur> {
            let monitor = self.monitor.get();
            let shown = self.material.get().is_some_and(|material| !material.plain && !material.acrylic);
            if !shown || monitor.0 < 1.0 || monitor.1 < 1.0 {
                return None;
            }
            let file = self.wallpaper.borrow().clone()?;
            Some(Blur { file, monitor, fit: self.fit.get().unwrap_or(Fit::Fill), around: self.around.get() })
        }

        /// The blurred wallpaper, once a window has made it.
        pub(super) fn blurred(&self) -> Option<gdk::Texture> {
            let wanted = self.wanted()?;
            if let Some((made, picture)) = self.shown.borrow().as_ref()
                && *made == wanted
            {
                return Some(picture.clone());
            }
            let picture = BLURRED.with_borrow(|all| all.get(&wanted).cloned())?;
            self.shown.replace(Some((wanted, picture.clone())));
            Some(picture)
        }

        /// Blur `texture` as `wanted` says and keep it for all windows; nothing while this window cannot draw yet.
        pub(super) fn blur(&self, texture: &gdk::Texture, wanted: Blur) {
            let Some(renderer) = self.obj().native().and_then(|native| native.renderer()) else { return };
            let (width, height) = wanted.monitor;
            #[allow(clippy::cast_precision_loss)] // picture sizes are far below 2^24
            let picture = (texture.width() as f32, texture.height() as f32);
            let (x, y, w, h) = super::placed(picture, wanted.monitor, wanted.fit);
            let snapshot = gtk::Snapshot::new();
            snapshot.push_blur(f64::from(super::RADIUS / super::SHRINK));
            snapshot.save();
            snapshot.scale(super::SHRINK.recip(), super::SHRINK.recip());
            if let Some(around) = wanted.around {
                snapshot.append_color(&around, &graphene::Rect::new(0.0, 0.0, width, height));
            }
            snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Trilinear, &graphene::Rect::new(x, y, w, h));
            snapshot.restore();
            snapshot.pop();
            let Some(node) = snapshot.to_node() else { return };
            let (small_width, small_height) = super::small(wanted.monitor);
            let area = graphene::Rect::new(0.0, 0.0, small_width, small_height);
            let made = renderer.render_texture(&node, Some(&area));
            // kept in memory of its own: the window, and its renderer, may close before the others
            let mut downloader = gdk::TextureDownloader::new(&made);
            downloader.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
            let (bytes, stride) = downloader.download_bytes();
            let format = gdk::MemoryFormat::R8g8b8a8Premultiplied;
            let kept = gdk::MemoryTexture::new(made.width(), made.height(), format, &bytes, stride);
            BLURRED.with_borrow_mut(|all| all.keep(wanted, kept.upcast()));
        }
    }

    impl WidgetImpl for MicaArea {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            #[allow(clippy::cast_precision_loss)] // window sizes are far below 2^24
            let bounds = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let Some(material) = self.material.get() else { return };
            let [red, green, blue] = material.tint;
            let tint = |alpha: f32| gdk::RGBA::new(red, green, blue, alpha);
            let solid = gdk::RGBA::new(material.solid, material.solid, material.solid, 1.0);
            if material.plain {
                snapshot.append_color(&solid, &bounds);
                return;
            }
            if material.acrylic {
                // over the compositor's blur of what is behind: the luminosity layer, then the tint
                snapshot.append_color(&tint(material.luminosity_opacity), &bounds);
                snapshot.append_color(&tint(material.tint_opacity), &bounds);
                return;
            }
            let Some(blurred) = self.blurred() else {
                snapshot.append_color(&solid, &bounds); // no picture, or not made yet: the solid fallback
                return;
            };
            let (width, height) = super::small(self.monitor.get());
            let whole = graphene::Rect::new(0.0, 0.0, width * super::SHRINK, height * super::SHRINK);
            let (left, top) = super::crop_origin(self.position.get(), self.monitor_at.get());
            snapshot.push_clip(&bounds);
            snapshot.push_blend(gsk::BlendMode::Luminosity);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(-left, -top));
            snapshot.append_texture(&blurred, &whole);
            snapshot.restore();
            snapshot.pop();
            snapshot.append_color(&tint(material.luminosity_opacity), &bounds);
            snapshot.pop();
            snapshot.append_color(&tint(material.tint_opacity), &bounds);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    /// The backdrop widget.
    pub struct MicaArea(ObjectSubclass<imp::MicaArea>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The backdrop and its following of the window.
pub struct Mica {
    /// The widget (behind everything).
    pub widget: MicaArea,
    services: Rc<Services>,
    polling: RefCell<Option<glib::SourceId>>,
    until: Cell<Option<std::time::Instant>>,
    /// The monitor the wallpaper was loaded for (its connector), and the window.
    output: RefCell<Option<String>>,
    window: RefCell<Option<glib::WeakRef<gtk::Window>>>,
    /// A secondary window's (Properties'): `AppSystemBackdrop(isSecondaryWindow: true)` draws Mica Alt as Mica.
    secondary: bool,
}

/// The wallpaper picture NeoDesk shows on the output `connector` (`[wallpaper]` mode "image": the output's own picture
/// from `per_monitor`, else `image`), with `~` expanded.
fn wallpaper_path(services: &Services, connector: Option<&str>) -> Option<PathBuf> {
    let config = services.config.borrow();
    if config.wallpaper.mode != "image" {
        return None;
    }
    let own = connector.and_then(|connector| {
        config.wallpaper.per_monitor.iter().find_map(|entry| {
            let (output, path) = entry.split_once('=')?;
            (output.trim() == connector).then(|| path.trim().to_owned())
        })
    });
    let image = own.unwrap_or_else(|| config.wallpaper.image.clone());
    if image.is_empty() {
        return neodesk_core::theme::builtin_wallpaper_path(&config.appearance.theme);
    }
    let resolved = image.strip_prefix("~/").map_or_else(|| PathBuf::from(&image), |rest| services.dirs.home.join(rest));
    if neodesk_core::theme::is_builtin_theme_wallpaper(&resolved)
        && let Some(themed) = neodesk_core::theme::builtin_wallpaper_path(&config.appearance.theme)
    {
        return Some(themed);
    }
    Some(resolved)
}

fn hyprland_socket() -> Option<PathBuf> {
    let signature = std::env::var_os(neodesk_core::compositor::hyprland::INSTANCE_VARIABLE)?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("hypr").join(signature).join(SOCKET_NAME))
}

/// The window's place from Hyprland: `at` of the client with our pid and this title.
fn ask_position(title: &str) -> Option<(f32, f32)> {
    let mut stream = UnixStream::connect(hyprland_socket()?).ok()?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT)).ok()?;
    stream.write_all(b"j/clients").ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    let clients: serde_json::Value = serde_json::from_str(&answer).ok()?;
    let pid = u64::from(std::process::id());
    let client = clients
        .as_array()?
        .iter()
        .filter(|c| c["pid"].as_u64() == Some(pid))
        .find(|c| c["title"].as_str() == Some(title))?;
    #[allow(clippy::cast_possible_truncation)] // logical pixels
    Some((client["at"][0].as_f64()? as f32, client["at"][1].as_f64()? as f32))
}

impl Mica {
    /// The backdrop for a window of `services`' palette; `secondary` for a window other than File Explorer's own.
    pub fn new(services: &Rc<Services>, secondary: bool) -> Rc<Self> {
        let widget: MicaArea = glib::Object::new();
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.set_can_target(false);
        let mica = Rc::new(Self {
            widget,
            services: Rc::clone(services),
            polling: RefCell::default(),
            until: Cell::default(),
            output: RefCell::default(),
            window: RefCell::default(),
            secondary,
        });
        mica.show_material(services.palette.get());
        mica.load_wallpaper();
        mica
    }

    /// The backdrop's material for `palette`, and the compositor's blur for Acrylic.
    fn show_material(&self, palette: Palette) {
        let backdrop = match Backdrop::named(&self.services.options().backdrop) {
            Backdrop::MicaAlt if self.secondary => Backdrop::Mica,
            backdrop => backdrop,
        };
        let shown = material(backdrop, palette);
        if self.widget.imp().material.replace(Some(shown)) != Some(shown) {
            self.widget.queue_draw();
            self.blur_wallpaper();
        }
        if backdrop.is_acrylic() {
            self.widget.add_css_class(ACRYLIC_CLASS);
        } else {
            self.widget.remove_css_class(ACRYLIC_CLASS);
        }
    }

    fn palette_of(window: &gtk::Window) -> Palette {
        if window.has_css_class(Palette::Light.class()) { Palette::Light } else { Palette::Dark }
    }

    /// The backdrop setting may have changed (SET-APP-02): taken at once.
    pub fn options_changed(&self) {
        let window = self.window.borrow().as_ref().and_then(glib::WeakRef::upgrade);
        self.show_material(window.as_ref().map_or_else(|| self.services.palette.get(), Self::palette_of));
    }

    /// NeoDesk's wallpaper may have changed: Mica is made from it again.
    pub fn look_changed(&self) {
        self.load_wallpaper();
    }

    fn load_wallpaper(&self) {
        let config = self.services.config.borrow();
        let imp = self.widget.imp();
        imp.fit.set(Some(Fit::named(&config.wallpaper.fit)));
        imp.around.set(gdk::RGBA::parse(&config.wallpaper.colour).ok());
        drop(config);
        let path = wallpaper_path(&self.services, self.output.borrow().as_deref());
        imp.wallpaper.replace(path.map(|path| {
            let changed = std::fs::metadata(&path).and_then(|file| file.modified()).ok();
            (path, changed)
        }));
        imp.asked.replace(None);
        self.widget.queue_draw();
        self.blur_wallpaper();
    }

    /// Have the wallpaper blurred for this window's monitor, unless a window has already done it. The picture is read
    /// off the main thread.
    fn blur_wallpaper(&self) {
        let imp = self.widget.imp();
        let Some(wanted) = imp.wanted() else { return };
        if self.widget.native().is_none() || imp.blurred().is_some() || imp.asked.borrow().as_ref() == Some(&wanted) {
            return;
        }
        imp.asked.replace(Some(wanted.clone()));
        let (sender, receiver) = futures_channel::oneshot::channel::<Option<gdk::Texture>>();
        let path = wanted.file.0.clone();
        std::thread::spawn(move || {
            let _ = sender.send(gdk::Texture::from_filename(&path).ok()); // the window went
        });
        let weak = self.widget.downgrade();
        glib::spawn_future_local(async move {
            if let (Ok(Some(texture)), Some(widget)) = (receiver.await, weak.upgrade()) {
                let imp = widget.imp();
                imp.blur(&texture, wanted);
                imp.asked.replace(None); // made, or asked for again once the window can draw
                widget.queue_draw();
            }
        });
    }

    /// Follow `window`: its monitor, its palette, and its place while it may be moving.
    pub fn follow(self: &Rc<Self>, window: &gtk::Window) {
        self.window.replace(Some(window.downgrade()));
        let weak = Rc::downgrade(self);
        window.connect_map(move |window| {
            if let Some(mica) = weak.upgrade() {
                mica.monitor_of(window);
                mica.poll_for(window);
            }
        });
        for property in ["is-active", "default-width", "default-height", "maximized", "css-classes"] {
            let weak = Rc::downgrade(self);
            window.connect_notify_local(Some(property), move |window, _| {
                if let Some(mica) = weak.upgrade() {
                    mica.show_material(Self::palette_of(window));
                    mica.monitor_of(window);
                    mica.poll_for(window);
                }
            });
        }
        let press = gtk::GestureClick::new();
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        let target = window.downgrade();
        press.connect_pressed(move |_, _, _, _| {
            if let (Some(mica), Some(window)) = (weak.upgrade(), target.upgrade()) {
                mica.poll_for(&window);
            }
        });
        window.add_controller(press);
    }

    fn monitor_of(&self, window: &gtk::Window) {
        let Some(surface) = window.surface() else { return };
        let Some(monitor) = WidgetExt::display(window).monitor_at_surface(&surface) else { return };
        let geometry = monitor.geometry();
        #[allow(clippy::cast_precision_loss)] // monitor sizes are far below 2^24
        let (size, at) =
            ((geometry.width() as f32, geometry.height() as f32), (geometry.x() as f32, geometry.y() as f32));
        let imp = self.widget.imp();
        let moved = imp.monitor_at.replace(at) != at;
        if imp.monitor.replace(size) != size || moved {
            self.widget.queue_draw();
        }
        let connector = monitor.connector().map(|c| c.to_string());
        if *self.output.borrow() == connector {
            self.blur_wallpaper(); // another size
        } else {
            self.output.replace(connector);
            self.load_wallpaper(); // another monitor may show another picture
        }
    }

    /// Ask for the window's place every frame for a while (a drag), then stop.
    fn poll_for(self: &Rc<Self>, window: &gtk::Window) {
        self.until.set(Some(std::time::Instant::now() + FOLLOW_FOR));
        if self.polling.borrow().is_some() || hyprland_socket().is_none() {
            return;
        }
        let (weak, target) = (Rc::downgrade(self), window.downgrade());
        let id = glib::timeout_add_local(POLL, move || {
            let (Some(mica), Some(window)) = (weak.upgrade(), target.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            let title = window.title().map_or_default(|t| t.to_string());
            if let Some(place) = ask_position(&title)
                && mica.widget.imp().position.replace(place) != place
            {
                mica.monitor_of(&window); // a window dragged to another monitor
                mica.widget.queue_draw();
            }
            if mica.until.get().is_some_and(|until| std::time::Instant::now() > until) {
                mica.polling.replace(None);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        self.polling.replace(Some(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_backdrop_has_its_material() {
        let alt = material(Backdrop::MicaAlt, Palette::Dark);
        assert!((alt.tint[0] - 10.0 / 255.0).abs() < f32::EPSILON && alt.tint_opacity.abs() < f32::EPSILON);
        assert!((material(Backdrop::MicaAlt, Palette::Light).tint[0] - 218.0 / 255.0).abs() < f32::EPSILON);
        assert!((material(Backdrop::Mica, Palette::Dark).tint_opacity - 0.8).abs() < f32::EPSILON);
        let thin = material(Backdrop::ThinAcrylic, Palette::Light);
        assert!(thin.acrylic && (thin.luminosity_opacity - 0.44).abs() < f32::EPSILON, "Thin Acrylic's own values");
        assert!(material(Backdrop::Acrylic, Palette::Dark).acrylic);
        assert!(material(Backdrop::Solid, Palette::Dark).plain);
        assert!(!material(Backdrop::Mica, Palette::Dark).acrylic);
        assert_eq!(Backdrop::named("thin-acrylic"), Backdrop::ThinAcrylic);
        assert_eq!(Backdrop::named("anything"), Backdrop::MicaAlt, "the default");
    }

    /// #160: every window blurred the wallpaper again.
    #[test]
    fn a_second_window_takes_the_wallpaper_the_first_one_blurred() {
        let changed = SystemTime::UNIX_EPOCH;
        let wallpaper =
            |monitor, fit| Blur { file: (PathBuf::from("/wallpaper.png"), Some(changed)), monitor, fit, around: None };
        let first = wallpaper((1920.0, 1080.0), Fit::Fill);
        let mut all = Blurred(Vec::new());
        assert_eq!(all.get(&first), None, "nothing is made yet");
        all.keep(first.clone(), 1);
        assert_eq!(all.get(&wallpaper((1920.0, 1080.0), Fit::Fill)), Some(&1), "the same wallpaper is not made again");
        assert_eq!(all.get(&wallpaper((2560.0, 1440.0), Fit::Fill)), None, "another monitor size is");
        assert_eq!(all.get(&wallpaper((1920.0, 1080.0), Fit::Centre)), None, "another fit is");
        let edited = Blur { file: (first.file.0.clone(), Some(changed + Duration::from_secs(1))), ..first.clone() };
        assert_eq!(all.get(&edited), None, "a picture changed on disk is");
        for (height, picture) in (0_u16..).zip(2..=KEPT) {
            all.keep(wallpaper((1000.0, f32::from(height) + 1.0), Fit::Fill), picture);
        }
        assert_eq!((all.0.len(), all.get(&first)), (KEPT, Some(&1)));
        all.keep(edited.clone(), 0);
        assert_eq!((all.0.len(), all.get(&edited), all.get(&first)), (KEPT, Some(&0), None), "the oldest goes first");
    }

    #[test]
    fn the_small_copy_covers_the_monitor() {
        assert_eq!(small((1920.0, 1080.0)), (240.0, 135.0));
        assert_eq!(small((1366.0, 768.0)), (171.0, 96.0), "rounded up, so no edge is left out");
    }

    #[test]
    fn a_window_on_a_second_monitor_shows_that_monitors_part() {
        // the second monitor starts where the first ends: a window 100 px into it shows the wallpaper 100 px in
        assert_eq!(crop_origin((1380.0, 50.0), (1280.0, 0.0)), (100.0, 50.0));
        assert_eq!(crop_origin((100.0, 50.0), (0.0, 0.0)), (100.0, 50.0));
    }

    #[test]
    fn the_picture_is_placed_as_the_wallpaper_places_it() {
        let (picture, monitor) = ((200.0, 100.0), (100.0, 100.0));
        assert_eq!(placed(picture, monitor, Fit::Fill), (-50.0, 0.0, 200.0, 100.0));
        assert_eq!(placed(picture, monitor, Fit::Contain), (0.0, 25.0, 100.0, 50.0));
        assert_eq!(placed(picture, monitor, Fit::Centre), (-50.0, 0.0, 200.0, 100.0));
        assert_eq!(placed(picture, monitor, Fit::Stretch), (0.0, 0.0, 100.0, 100.0));
    }
}
