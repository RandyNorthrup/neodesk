// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Mica Alt, File Explorer's default backdrop (THEME-03, Q4; reports/files-spike-mica.md): NeoDesk's wallpaper,
//! blurred once per wallpaper and monitor on the GPU, cropped at the window's place, with the luminosity blend and
//! the tint on top. Hyprland sends no event when a window moves, so the place is asked for, and only while the
//! window may be moving: when it is mapped, resized or activated, and for a short while after a press on its title
//! bar. At rest nothing is polled.
//!
//! The tint colours are `WinUI`'s (`Common_themeresources_any.xaml`: Mica Alt `#0A0A0A` dark, `#DADADA` light); the
//! opacities are those the spike settled on until a Windows capture or the owner's eye confirms them. Without a
//! wallpaper picture (NeoDesk's plain-colour wallpaper) the backdrop is Mica's own tint, `#202020` / `#F3F3F3`.

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::services::{Palette, Services};

/// The blur's radius, in logical pixels (the spike's).
const RADIUS: f32 = 60.0;
const POLL: Duration = Duration::from_millis(16);
/// How long after a press on the title bar the place is followed (a drag ends well within it, or presses again).
const FOLLOW_FOR: Duration = Duration::from_secs(3);
const SOCKET_TIMEOUT: Duration = Duration::from_millis(200);
const SOCKET_NAME: &str = ".socket.sock";

/// A Mica material: tint colour (grey level) and opacities.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Material {
    tint: f32,
    tint_opacity: f32,
    luminosity_opacity: f32,
    /// What shows with no wallpaper picture: `WinUI`'s Mica tint, the colour Windows' own solid fallback uses.
    solid: f32,
}

fn grey(level: u8) -> f32 {
    f32::from(level) / 255.0
}

fn mica_alt(palette: Palette) -> Material {
    match palette {
        Palette::Dark => Material { tint: grey(0x0a), tint_opacity: 0.0, luminosity_opacity: 1.0, solid: grey(0x20) },
        Palette::Light => Material { tint: grey(0xda), tint_opacity: 0.5, luminosity_opacity: 1.0, solid: grey(0xf3) },
    }
}

mod imp {
    use super::{Cell, Material, RefCell, gdk, graphene, gsk};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct MicaArea {
        pub wallpaper: RefCell<Option<gdk::Texture>>,
        pub baked: RefCell<Option<(gdk::Texture, (f32, f32))>>,
        pub monitor: Cell<(f32, f32)>,
        pub position: Cell<(f32, f32)>,
        pub material: Cell<Option<Material>>,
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

    fn cover(texture: &gdk::Texture, width: f32, height: f32) -> graphene::Rect {
        #[allow(clippy::cast_precision_loss)] // picture sizes are far below 2^24
        let (w, h) = (texture.width() as f32, texture.height() as f32);
        let scale = (width / w).max(height / h);
        graphene::Rect::new((width - w * scale) / 2.0, (height - h * scale) / 2.0, w * scale, h * scale)
    }

    impl MicaArea {
        fn baked(&self, texture: &gdk::Texture) -> Option<gdk::Texture> {
            let monitor = self.monitor.get();
            if let Some((baked, size)) = self.baked.borrow().as_ref()
                && *size == monitor
            {
                return Some(baked.clone());
            }
            let renderer = self.obj().native()?.renderer()?;
            let (width, height) = monitor;
            let snapshot = gtk::Snapshot::new();
            snapshot.push_blur(f64::from(super::RADIUS));
            snapshot.append_texture(texture, &cover(texture, width, height));
            snapshot.pop();
            let node = snapshot.to_node()?;
            let baked = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
            self.baked.replace(Some((baked.clone(), monitor)));
            Some(baked)
        }
    }

    impl WidgetImpl for MicaArea {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            #[allow(clippy::cast_precision_loss)] // window sizes are far below 2^24
            let bounds = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let Some(material) = self.material.get() else { return };
            let solid = gdk::RGBA::new(material.solid, material.solid, material.solid, 1.0);
            let wallpaper = self.wallpaper.borrow().clone();
            let Some(baked) = wallpaper.and_then(|t| self.baked(&t)) else {
                snapshot.append_color(&solid, &bounds); // no picture: the solid fallback
                return;
            };
            let (width, height) = self.monitor.get();
            let (left, top) = self.position.get();
            snapshot.push_clip(&bounds);
            snapshot.push_blend(gsk::BlendMode::Luminosity);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(-left, -top));
            snapshot.append_texture(&baked, &graphene::Rect::new(0.0, 0.0, width, height));
            snapshot.restore();
            snapshot.pop();
            snapshot.append_color(
                &gdk::RGBA::new(material.tint, material.tint, material.tint, material.luminosity_opacity),
                &bounds,
            );
            snapshot.pop();
            snapshot.append_color(
                &gdk::RGBA::new(material.tint, material.tint, material.tint, material.tint_opacity),
                &bounds,
            );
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
}

/// The wallpaper image NeoDesk shows (`[wallpaper]` mode "image"), with `~` expanded.
fn wallpaper_path(services: &Services) -> Option<PathBuf> {
    let config = services.config.borrow();
    if config.wallpaper.mode != "image" || config.wallpaper.image.is_empty() {
        return None;
    }
    let image = &config.wallpaper.image;
    Some(image.strip_prefix("~/").map_or_else(|| PathBuf::from(image), |rest| services.dirs.home.join(rest)))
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
    /// The backdrop for a window of `services`' palette.
    pub fn new(services: &Rc<Services>) -> Rc<Self> {
        let widget: MicaArea = glib::Object::new();
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.set_can_target(false);
        let mica = Rc::new(Self {
            widget,
            services: Rc::clone(services),
            polling: RefCell::default(),
            until: Cell::default(),
        });
        mica.widget.imp().material.set(Some(mica_alt(services.palette.get())));
        mica.load_wallpaper();
        mica
    }

    fn load_wallpaper(&self) {
        let Some(path) = wallpaper_path(&self.services) else { return };
        let (sender, receiver) = futures_channel::oneshot::channel::<Option<gdk::Texture>>();
        std::thread::spawn(move || {
            let _ = sender.send(gdk::Texture::from_filename(&path).ok()); // the window went
        });
        let weak = self.widget.downgrade();
        glib::spawn_future_local(async move {
            if let (Ok(texture), Some(widget)) = (receiver.await, weak.upgrade()) {
                widget.imp().wallpaper.replace(texture);
                widget.imp().baked.replace(None);
                widget.queue_draw();
            }
        });
    }

    /// Follow `window`: its monitor's size, its palette, and its place while it may be moving.
    pub fn follow(self: &Rc<Self>, window: &gtk::ApplicationWindow) {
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
                    let palette =
                        if window.has_css_class(Palette::Light.class()) { Palette::Light } else { Palette::Dark };
                    mica.widget.imp().material.set(Some(mica_alt(palette)));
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

    fn monitor_of(&self, window: &gtk::ApplicationWindow) {
        let Some(surface) = window.surface() else { return };
        let Some(monitor) = WidgetExt::display(window).monitor_at_surface(&surface) else { return };
        let geometry = monitor.geometry();
        #[allow(clippy::cast_precision_loss)] // monitor sizes are far below 2^24
        let size = (geometry.width() as f32, geometry.height() as f32);
        if self.widget.imp().monitor.replace(size) != size {
            self.widget.queue_draw();
        }
    }

    /// Ask for the window's place every frame for a while (a drag), then stop.
    fn poll_for(self: &Rc<Self>, window: &gtk::ApplicationWindow) {
        self.until.set(Some(std::time::Instant::now() + FOLLOW_FOR));
        if self.polling.borrow().is_some() || hyprland_socket().is_none() {
            return;
        }
        let (weak, target) = (Rc::downgrade(self), window.downgrade());
        let id = glib::timeout_add_local(POLL, move || {
            let (Some(mica), Some(window)) = (weak.upgrade(), target.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            let title = window.title().map(|t| t.to_string()).unwrap_or_default();
            if let Some(place) = ask_position(&title)
                && mica.widget.imp().position.replace(place) != place
            {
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
    fn mica_alt_takes_winui_tints() {
        assert!((mica_alt(Palette::Dark).tint - 10.0 / 255.0).abs() < f32::EPSILON);
        assert!((mica_alt(Palette::Light).tint - 218.0 / 255.0).abs() < f32::EPSILON);
        assert!(mica_alt(Palette::Dark).tint_opacity.abs() < f32::EPSILON);
    }
}
