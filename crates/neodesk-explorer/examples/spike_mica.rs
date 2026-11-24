// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Spike (File Explorer, Phase 0): Mica drawn from the wallpaper at the window's place on the monitor.
//!
//! Windows' Mica is the desktop wallpaper, blurred and tinted, as seen at the window's position (not the windows
//! behind it). This window draws exactly that from a wallpaper file: the picture scaled to cover the monitor,
//! offset by the window's position (read from Hyprland's socket, which reports no event when a window moves), blurred,
//! then the luminosity and tint layers of Mica or Mica Alt. Two ways to blur are compared: GTK's blur node on every
//! frame (`live`), or the whole monitor's picture blurred once on the GPU into a texture that each frame only crops
//! (`baked`).
//!
//! Usage: `spike_mica WALLPAPER MONITOR_WIDTH MONITOR_HEIGHT live|baked mica|alt dark|light RADIUS`. It writes lines on
//! stdout: `ready`, `moved X Y AT_US` when it sees a new position, `frame PAINT_US X Y AT_US` after every frame
//! (times from `CLOCK_MONOTONIC`), and on the `measure N` request (stdin) draws N frames in a row and writes
//! `measured N`. Run it through `tests/spikes/mica.py`, which runs it on the nested Hyprland only.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene, gsk};

/// How often the window asks Hyprland where it is (Hyprland sends no event for a move).
const POSITION_POLL: Duration = Duration::from_millis(16);
const SOCKET_TIMEOUT: Duration = Duration::from_millis(250);
const WINDOW_SIZE: (i32, i32) = (700, 450);

/// A Mica material: the tint colour and the two opacities over the blurred wallpaper.
#[derive(Clone, Copy)]
pub struct Material {
    tint: (f32, f32, f32),
    tint_opacity: f32,
    luminosity_opacity: f32,
}

/// `WinUI`'s base colours (`Common_themeresources_any.xaml`, `SolidBackgroundFillColorBase{,Alt}`) with the opacities
/// Windows' `MicaController` uses by default, which no open source states: these are the values reimplementations of
/// Mica use (tint 0.8 dark / 0.5 light for Mica, 0 dark / 0.5 light for Mica Alt; luminosity 1), to be confirmed by a
/// capture on Windows or by the owner's eye.
fn material(kind: &str, dark: bool) -> Material {
    let grey = |v: u8| f32::from(v) / 255.0;
    match (kind, dark) {
        ("alt", true) => {
            Material { tint: (grey(0x0a), grey(0x0a), grey(0x0a)), tint_opacity: 0.0, luminosity_opacity: 1.0 }
        }
        ("alt", false) => {
            Material { tint: (grey(0xda), grey(0xda), grey(0xda)), tint_opacity: 0.5, luminosity_opacity: 1.0 }
        }
        (_, true) => {
            Material { tint: (grey(0x20), grey(0x20), grey(0x20)), tint_opacity: 0.8, luminosity_opacity: 1.0 }
        }
        (_, false) => {
            Material { tint: (grey(0xf3), grey(0xf3), grey(0xf3)), tint_opacity: 0.5, luminosity_opacity: 1.0 }
        }
    }
}

mod imp {
    use super::{Cell, Material, RefCell, gdk, graphene, gsk};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct Mica {
        pub wallpaper: RefCell<Option<gdk::Texture>>,
        pub monitor: Cell<(f32, f32)>,
        pub position: Cell<(f32, f32)>,
        pub radius: Cell<f32>,
        pub baked: Cell<bool>,
        pub baked_texture: RefCell<Option<gdk::Texture>>,
        pub material: Cell<Option<Material>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Mica {
        const NAME: &'static str = "NeodeskSpikeMica";
        type Type = super::Mica;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Mica {}

    impl Mica {
        /// The monitor's wallpaper as a node: the picture covering the monitor, blurred.
        fn blurred_monitor(&self, texture: &gdk::Texture) -> Option<gsk::RenderNode> {
            let (width, height) = self.monitor.get();
            let snapshot = gtk::Snapshot::new();
            snapshot.push_blur(f64::from(self.radius.get()));
            snapshot.append_texture(texture, &cover(texture, width, height));
            snapshot.pop();
            snapshot.to_node()
        }

        fn baked(&self, texture: &gdk::Texture) -> Option<gdk::Texture> {
            if let Some(baked) = self.baked_texture.borrow().as_ref() {
                return Some(baked.clone());
            }
            let renderer = self.obj().native()?.renderer()?;
            let (width, height) = self.monitor.get();
            let node = self.blurred_monitor(texture)?;
            let baked = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
            self.baked_texture.replace(Some(baked.clone()));
            Some(baked)
        }
    }

    /// Where a picture lies when scaled to cover a monitor of `width` by `height` (centred, cropped).
    fn cover(texture: &gdk::Texture, width: f32, height: f32) -> graphene::Rect {
        #[allow(clippy::cast_precision_loss)] // picture sizes are far below 2^24
        let (w, h) = (texture.width() as f32, texture.height() as f32);
        let scale = (width / w).max(height / h);
        graphene::Rect::new((width - w * scale) / 2.0, (height - h * scale) / 2.0, w * scale, h * scale)
    }

    impl WidgetImpl for Mica {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            #[allow(clippy::cast_precision_loss)] // window sizes are far below 2^24
            let bounds = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let Some(texture) = self.wallpaper.borrow().clone() else { return };
            let Some(material) = self.material.get() else { return };
            let (width, height) = self.monitor.get();
            let (left, top) = self.position.get();
            let (red, green, blue) = material.tint;
            snapshot.push_clip(&bounds);
            // The luminosity layer: the wallpaper's colours (below) with the tint's lightness (above).
            snapshot.push_blend(gsk::BlendMode::Luminosity);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(-left, -top));
            if self.baked.get() {
                if let Some(baked) = self.baked(&texture) {
                    snapshot.append_texture(&baked, &graphene::Rect::new(0.0, 0.0, width, height));
                }
            } else if let Some(node) = self.blurred_monitor(&texture) {
                snapshot.append_node(&node);
            }
            snapshot.restore();
            snapshot.pop();
            snapshot.append_color(&gdk::RGBA::new(red, green, blue, material.luminosity_opacity), &bounds);
            snapshot.pop();
            // Then the tint itself.
            snapshot.append_color(&gdk::RGBA::new(red, green, blue, material.tint_opacity), &bounds);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    /// The Mica background.
    pub struct Mica(ObjectSubclass<imp::Mica>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The window's position from Hyprland: `at` of the client whose pid is ours.
fn ask_position(socket: &PathBuf, pid: u32) -> Option<(f32, f32)> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT)).ok()?;
    stream.write_all(b"j/clients").ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    let clients: serde_json::Value = serde_json::from_str(&answer).ok()?;
    let client = clients.as_array()?.iter().find(|c| c["pid"].as_u64() == Some(u64::from(pid)))?;
    #[allow(clippy::cast_possible_truncation)] // logical pixels
    Some((client["at"][0].as_f64()? as f32, client["at"][1].as_f64()? as f32))
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// After every frame, a `frame` line with its paint time; while measuring, the next frame.
fn report_frames(window: &gtk::ApplicationWindow, mica: &Mica, measuring: &Rc<Cell<u32>>) {
    let Some(clock) = window.frame_clock() else { return };
    let painting = Rc::new(Cell::new(0_i64));
    let started = painting.clone();
    clock.connect_before_paint(move |_| started.set(glib::monotonic_time()));
    let (mica, left) = (mica.clone(), measuring.clone());
    clock.connect_after_paint(move |_| {
        let now = glib::monotonic_time();
        let (x, y) = mica.imp().position.get();
        say(&format!("frame {} {x} {y} {now}", now - painting.get()));
        match left.get() {
            0 => {}
            1 => {
                left.set(0);
                say("measured");
            }
            n => {
                left.set(n - 1);
                mica.queue_draw();
            }
        }
    });
}

/// Follow the window's position: a thread asks Hyprland, the main loop redraws when it changed.
fn follow_position(mica: &Mica, socket: PathBuf) {
    let (positions, seen) = mpsc::channel();
    let pid = std::process::id();
    std::thread::spawn(move || {
        loop {
            if let Some(position) = ask_position(&socket, pid)
                && positions.send(position).is_err()
            {
                return;
            }
            std::thread::sleep(POSITION_POLL);
        }
    });
    let mica = mica.clone();
    glib::timeout_add_local(POSITION_POLL, move || {
        while let Ok(position) = seen.try_recv() {
            if mica.imp().position.get() != position {
                mica.imp().position.set(position);
                say(&format!("moved {} {} {}", position.0, position.1, glib::monotonic_time()));
                mica.queue_draw();
            }
        }
        glib::ControlFlow::Continue
    });
}

/// `measure N` requests on stdin: draw N frames in a row.
fn serve_requests(mica: &Mica, measuring: &Rc<Cell<u32>>) {
    let (requests, asked) = mpsc::channel::<u32>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(Ok(frames)) = line.strip_prefix("measure ").map(str::parse)
                && requests.send(frames).is_err()
            {
                return;
            }
        }
    });
    let (mica, left) = (mica.clone(), measuring.clone());
    glib::timeout_add_local(POSITION_POLL, move || {
        if let Ok(frames) = asked.try_recv() {
            left.set(frames.max(1));
            mica.queue_draw();
        }
        glib::ControlFlow::Continue
    });
}

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, wallpaper, width, height, strategy, kind, theme, radius] = args.as_slice() else {
        say("usage: spike_mica WALLPAPER MONITOR_WIDTH MONITOR_HEIGHT live|baked mica|alt dark|light RADIUS");
        return glib::ExitCode::FAILURE;
    };
    let (Ok(width), Ok(height), Ok(radius)) = (width.parse::<f32>(), height.parse::<f32>(), radius.parse::<f32>())
    else {
        say("bad numbers");
        return glib::ExitCode::FAILURE;
    };
    let socket = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_default())
        .join("hypr")
        .join(std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default())
        .join(".socket.sock");
    let (wallpaper, strategy, kind, dark) = (wallpaper.clone(), strategy.clone(), kind.clone(), theme == "dark");
    let app = gtk::Application::builder().application_id("org.neodesk.SpikeMica").build();
    app.connect_activate(move |app| {
        let texture = match gdk::Texture::from_filename(&wallpaper) {
            Ok(texture) => texture,
            Err(error) => {
                say(&format!("error {error}"));
                app.quit();
                return;
            }
        };
        let mica: Mica = glib::Object::new();
        let imp = mica.imp();
        imp.wallpaper.replace(Some(texture));
        imp.monitor.set((width, height));
        imp.radius.set(radius);
        imp.baked.set(strategy == "baked");
        imp.material.set(Some(material(&kind, dark)));
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Mica spike")
            .default_width(WINDOW_SIZE.0)
            .default_height(WINDOW_SIZE.1)
            .decorated(false)
            .child(&mica)
            .build();
        window.present();
        let measuring = Rc::new(Cell::new(0_u32));
        report_frames(&window, &mica, &measuring);
        follow_position(&mica, socket.clone());
        serve_requests(&mica, &measuring);
        say("ready");
    });
    app.run_with_args::<&str>(&[])
}
