// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Screenshots and screen recording (docs/native/screenshots.md), in the macOS style.
//!
//! A key (`neodesk screenshot ACTION`) freezes the screen: every output is copied at once, as it is at that moment
//! ([`wayland`]), and the windows and pointer are asked of the compositor beside it ([`windows`]). Then, by key:
//! the whole screen is saved at once (`screen`), the focused window is (`window`), or the frozen screen is shown
//! over everything for a selection (`selection`: a rectangle, Space for a window) or with the toolbar (`toolbar`:
//! every mode, recording, options). What is chosen is cut from the frozen pictures ([`pixels`]), saved to
//! `~/Pictures/Screenshots` and put on the clipboard ([`save`]), and a thumbnail floats bottom right
//! ([`thumbnail`]). A recording ([`record`]) shows in the bar until the bar's indicator or the toolbar key stops it.
//!
//! Nothing is captured but at a key, and nothing leaves the machine: the pictures go to the user's folder and the
//! clipboard only. Nothing runs between keys: the capture thread waits in `poll`, and the frozen pictures are let go
//! as soon as the capture is saved or cancelled.

pub mod annotate;
pub mod boost;
pub mod gpu;
pub mod keys;
pub mod overlay;
pub mod pixels;
pub mod protocols;
pub mod record;
pub mod save;
pub mod select;
pub mod thumbnail;
pub mod toolbar;
pub mod wayland;
pub mod windows;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio};
use neodesk_core::config;
use serde_json::{Map, Value, json};

use self::overlay::{Hooks as OverlayHooks, Overlay};
use self::pixels::{Area, Frame, Layout, Pixels, Screen};
use self::record::{Recording, Sound, Target};
use self::select::{Goal, Mode, Selection, Taken};
use self::thumbnail::{Hooks as ThumbnailHooks, Thumbnail};
use self::wayland::{Client, Picture, WindowCopy};
use self::windows::Scene;
use crate::latency::{self, Latency};

/// The actions a request may ask for.
pub const ACTIONS: [&str; 6] = ["screen", "selection", "toolbar", "window", "stop", "status"];
/// The latency kind a key-to-overlay time is kept under (`neodesk stats`).
pub const LATENCY_KIND: &str = "screenshot";
/// The image viewer's desktop entry (a picture opens in it).
const VIEWER: &str = "org.neodesk.ImageViewer.desktop";
/// The files saved lately that `status` reports.
const SAVED_KEPT: usize = 8;
/// The size (logical pixels) and blur of the glass drawn ahead of the first key.
const REHEARSAL_BLURRED: f32 = 64.0;
const REHEARSAL_BLUR_PX: f32 = 24.0;

/// Say in the journal what went wrong with a capture.
pub fn warn(message: &str) {
    glib::g_warning!("neodesk-shell", "screenshot: {message}");
}

/// What to do once the screen is frozen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// Save the whole screen (the pointer's output, or every output).
    Screen,
    /// Save the focused window.
    Window,
    /// Show the frozen screen for a selection, in this mode.
    Select(Mode),
    /// Show the frozen screen with the toolbar.
    Toolbar,
}

/// One output's frozen picture: in memory (shared with GTK's texture, not copied), or a buffer on the GPU that GTK
/// shows as it is and that is read back only to be saved.
enum Still {
    Memory { width: u32, height: u32, data: glib::Bytes, red_first: bool },
    Gpu { buffer: gpu::Dmabuf, layout: Layout },
}

/// The screen at the key: the outputs, their pictures, the scene, the time.
struct Frozen {
    screens: Vec<Screen>,
    frames: Vec<Still>,
    scene: Scene,
    when: glib::DateTime,
}

impl Frozen {
    /// Every picture in memory: those on the GPU are read back (a few milliseconds each: on the save worker).
    ///
    /// # Errors
    /// A GPU picture could not be read.
    fn read_back(&mut self) -> Result<(), String> {
        for frame in &mut self.frames {
            if let Still::Gpu { buffer, layout } = frame {
                let (pixels, red_first) = wayland::read_back(buffer, *layout)?;
                let (width, height) = (pixels.width, pixels.height);
                *frame = Still::Memory { width, height, data: glib::Bytes::from_owned(pixels.data), red_first };
            }
        }
        Ok(())
    }

    /// The picture of `taken`, every picture read back first.
    ///
    /// # Errors
    /// It is on no output, or a GPU picture could not be read.
    fn cut(&mut self, taken: &Taken) -> Result<Pixels, String> {
        self.read_back()?;
        let on_no_screen = || "the selection is on no screen".to_owned();
        let (area, outline) = match taken {
            Taken::Screen(name) => {
                let s = self.screens.iter().find(|s| s.name == *name).ok_or_else(on_no_screen)?;
                (Area { x: s.x, y: s.y, width: s.width, height: s.height }, None)
            }
            Taken::AllScreens => return Err("every screen is saved as a picture of its own".to_owned()),
            Taken::Area(area) | Taken::Window { frame: area, .. } => (*area, None),
            Taken::Lasso(points) => (Area::around(points).ok_or_else(on_no_screen)?, Some(points.as_slice())),
        };
        let frames: Vec<Frame<'_>> = self
            .frames
            .iter()
            .map(|frame| match frame {
                Still::Memory { width, height, data, red_first } => {
                    Frame { width: *width, height: *height, data, red_first: *red_first }
                }
                Still::Gpu { .. } => Frame { width: 0, height: 0, data: &[], red_first: false }, // read back above
            })
            .collect();
        pixels::compose(&self.screens, &frames, &area, outline).ok_or_else(on_no_screen)
    }

    /// The pictures one capture saves, each with its file name: one per screen, numbered as macOS numbers them, for
    /// every screen (each at its own scale), else the one picture.
    fn parts(&self, taken: Taken) -> Vec<(Option<usize>, Taken)> {
        if taken != Taken::AllScreens {
            return vec![(None, taken)];
        }
        let mut screens: Vec<&Screen> = self.screens.iter().collect();
        screens.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        screens
            .into_iter()
            .enumerate()
            .map(|(index, screen)| (Some(index + 1), Taken::Screen(screen.name.clone())))
            .collect()
    }
}

/// A recording under way, and the thumbnail it will show.
struct Recorded {
    recording: Recording,
    /// Its thumbnail's picture, being cut on the worker (None: it has none).
    picture: Option<futures_channel::oneshot::Receiver<Result<Pixels, String>>>,
    monitor: Option<String>,
}

struct Inner {
    client: RefCell<Option<Client>>,
    overlay: Overlay,
    thumbnail: Thumbnail,
    recording: RefCell<Option<Recorded>>,
    frozen: RefCell<Option<Frozen>>,
    /// A key's capture is under way (a second key waits for nothing: it is ignored).
    freezing: Cell<bool>,
    home: PathBuf,
    runtime: Option<PathBuf>,
    config_file: PathBuf,
    latency: Latency,
    sound: RefCell<String>,
    all_screens: Cell<bool>,
    last_mode: Cell<(Mode, Goal)>,
    last_region: Cell<Option<Area>>,
    /// How many times the screen was copied (each at a key): `status` reports it.
    captures: Cell<u64>,
    /// Whether the last copy of the screen was kept on the GPU (None before any): `status` reports it.
    on_gpu: Cell<Option<bool>>,
    /// How many windows were copied alone (Hyprland's toplevel export): `status` reports it.
    windows_alone: Cell<u64>,
    saved: RefCell<VecDeque<String>>,
    problem: RefCell<Option<String>>,
    /// The clipboard offer of ours, and the file it is.
    offered: RefCell<Option<(u64, PathBuf)>>,
    next_offer: Cell<u64>,
    worker: glib::ThreadPool,
}

/// Screenshots and recording.
#[derive(Clone)]
pub struct Screenshots(Rc<Inner>);

impl Screenshots {
    /// The feature, idle: nothing is made or captured until [`Screenshots::prepare_steps`] or a key.
    ///
    /// # Errors
    /// The worker thread could not be made.
    pub fn new(dirs: &neodesk_core::paths::XdgDirs, latency: Latency, sound: &str) -> Result<Self, String> {
        let worker = glib::ThreadPool::exclusive(1).map_err(|err| format!("no worker for screenshots: {err}"))?;
        let screenshots = Self(Rc::new(Inner {
            client: RefCell::new(None),
            overlay: Overlay::new(),
            thumbnail: Thumbnail::new(),
            recording: RefCell::new(None),
            frozen: RefCell::new(None),
            freezing: Cell::new(false),
            home: dirs.home.clone(),
            runtime: dirs.runtime_dir.clone(),
            config_file: dirs.config_file(),
            latency,
            sound: RefCell::new(sound.to_owned()),
            all_screens: Cell::new(false),
            last_mode: Cell::new((Mode::Region, Goal::Picture)),
            last_region: Cell::new(None),
            captures: Cell::new(0),
            on_gpu: Cell::new(None),
            windows_alone: Cell::new(0),
            saved: RefCell::new(VecDeque::new()),
            problem: RefCell::new(None),
            offered: RefCell::new(None),
            next_offer: Cell::new(1),
            worker,
        }));
        screenshots.wire();
        screenshots.forget_old_recording();
        Ok(screenshots)
    }

    fn wire(&self) {
        let weak = Rc::downgrade(&self.0);
        let cancel = weak.clone();
        let sound = weak.clone();
        self.0.overlay.set_hooks(OverlayHooks {
            take: Box::new(move |taken, goal| {
                if let Some(inner) = weak.upgrade() {
                    Self(inner).take(taken, goal);
                }
            }),
            cancel: Box::new(move || {
                if let Some(inner) = cancel.upgrade() {
                    Self(inner).cancel();
                }
            }),
            sound: Box::new(move |name| {
                if let Some(inner) = sound.upgrade() {
                    Self(inner).remember_sound(name);
                }
            }),
        });
        let (open, annotate_weak, discard) = (Rc::downgrade(&self.0), Rc::downgrade(&self.0), Rc::downgrade(&self.0));
        self.0.thumbnail.set_hooks(ThumbnailHooks {
            open: Box::new(move |path| {
                if open.upgrade().is_some() {
                    open_file(path);
                }
            }),
            annotate: Box::new(move |path| {
                if let Some(inner) = annotate_weak.upgrade() {
                    let shots = Self(inner);
                    let shots_cb = shots.clone();
                    annotate::open_editor(
                        path,
                        Rc::new(move |saved_path, png| {
                            shots_cb.offer_clipboard(saved_path, png);
                        }),
                    );
                }
            }),
            discard: Box::new(move |path| {
                if let Some(inner) = discard.upgrade() {
                    Self(inner).discard(path);
                }
            }),
        });
    }

    /// A recording left by a desktop process that ended while recording has ended with it (its programs were
    /// stopped with it): the bar must not show it.
    fn forget_old_recording(&self) {
        if let Some(state) = self.state_file() {
            let _ = std::fs::remove_file(state); // usually there is none
        }
    }

    fn state_file(&self) -> Option<PathBuf> {
        self.0.runtime.as_ref().map(|r| r.join(neodesk_core::ipc::RECORDING_FILE))
    }

    /// The steps that make everything ready ahead of the first key (the warm-up queue): the capture thread and its
    /// connection, the surfaces, and a first drawing of the toolbar. Nothing is captured.
    #[must_use]
    pub fn prepare_steps(&self) -> Vec<crate::ui::warmup::Step> {
        let mut steps: Vec<crate::ui::warmup::Step> = Vec::new();
        let this = self.clone();
        steps.push(crate::ui::warmup::named("screenshots: the capture thread started", move || {
            crate::trace::startup("warm-up: screenshots");
            this.client();
        }));
        let this = self.clone();
        steps.push(crate::ui::warmup::named("screenshots: the overlay's surfaces made", move || {
            this.0.overlay.prepare();
        }));
        let this = self.clone();
        steps.push(crate::ui::warmup::named("screenshots: the thumbnail's surface made", move || {
            this.0.thumbnail.prepare();
        }));
        let this = self.clone();
        steps.push(crate::ui::warmup::named("screenshots: the toolbar laid out", move || this.rehearse()));
        steps
    }

    /// Draw the toolbar and a frozen picture once, offscreen, through a surface's renderer (GTK's GL pipelines for
    /// them are made now, not at the first key): the toolbar one drawing per step of the start-up work (all of them
    /// in one step held the main loop for 20 ms), then the pictures.
    ///
    /// Through each overlay surface's own renderer, which draws that output's first frame: drawn through another
    /// surface's, the toolbar's first frame still made its GL programs (60 to 80 ms in the test compositor).
    fn rehearse(&self) {
        let toolbar = self.0.overlay.toolbar().widget().clone();
        let _ = toolbar.measure(gtk::Orientation::Horizontal, -1);
        let always: Rc<dyn Fn() -> bool> = Rc::new(|| true);
        let mut steps = Vec::new();
        for renderer in self.0.overlay.renderers() {
            steps.extend(crate::ui::rehearse::steps(&renderer, &toolbar, &always, "the screenshot toolbar"));
            steps.push(crate::ui::warmup::named("screenshots: a picture drawn", move || rehearse_pictures(&renderer)));
        }
        let this = self.clone();
        steps.push(crate::ui::warmup::named("screenshots: a GPU picture asked for", move || this.rehearse_gpu()));
        crate::ui::warmup::next(steps);
    }

    /// Where the screen is kept on the GPU, a frozen picture drawn once through each overlay surface's renderer from a
    /// buffer of the GPU's (EGL's image and the texture made of it are made now, not in the first key's frame).
    fn rehearse_gpu(&self) {
        let Some(rehearsal) = self.0.client.borrow().as_ref().map(Client::rehearsal) else { return };
        let renderers = self.0.overlay.renderers();
        glib::MainContext::default().spawn_local(async move {
            let Some(buffer) = rehearsal.await else { return };
            let Ok(texture) = gpu_texture(&buffer) else { return };
            let size = f32::from(u8::try_from(buffer.width).unwrap_or(u8::MAX));
            let node = gtk::gsk::TextureNode::new(&texture, &gtk::graphene::Rect::new(0.0, 0.0, size, size));
            for renderer in renderers {
                crate::ui::rehearse::ahead(&renderer, node.upcast_ref(), None);
            }
            crate::trace::startup("warm-up: screenshots: a GPU picture drawn");
        });
    }

    fn client(&self) -> std::cell::Ref<'_, Option<Client>> {
        // a connection the compositor ended (it restarted, or closed it) is made again at the next key
        let gone = self.0.client.borrow().as_ref().is_some_and(|client| !client.is_alive());
        if gone {
            self.0.client.replace(None);
        }
        if self.0.client.borrow().is_none() {
            match Client::start(shown_layouts()) {
                Ok(client) => {
                    self.0.client.replace(Some(client));
                }
                Err(problem) => warn(&problem),
            }
        }
        self.0.client.borrow()
    }

    /// The sound chosen in the config changed (the file was edited, or Settings saved it).
    pub fn set_sound(&self, sound: &str) {
        self.0.sound.replace(sound.to_owned());
        self.0.overlay.toolbar().show_sound(sound);
    }

    /// Copy every connected output into CPU-readable BGRA [`Pixels`] for tools like the Screen Colour Picker.
    pub fn capture_pixels(&self, done: impl FnOnce(Result<Vec<(Screen, Pixels)>, String>) + 'static) {
        let capture = {
            let client = self.client();
            let Some(client) = client.as_ref() else {
                done(Err("the screen cannot be copied (no connection to the compositor)".to_owned()));
                return;
            };
            client.capture()
        };
        let screens = overlay::screens();
        glib::MainContext::default().spawn_local(async move {
            let shots = match capture.await {
                Ok(shots) => shots,
                Err(problem) => {
                    done(Err(problem));
                    return;
                }
            };
            let mut shots = shots;
            let mut out = Vec::with_capacity(screens.len());
            for screen in screens {
                let Some(idx) = shots.iter().position(|s| s.output == screen.name) else { continue };
                let shot = shots.swap_remove(idx);
                let screen = screen.with_picture(shot.picture.size());
                let (mut pixels, red_first) = match shot.picture {
                    Picture::Memory { pixels, red_first } => (pixels, red_first),
                    Picture::Gpu { buffer, layout } => match wayland::read_back(&buffer, layout) {
                        Ok(pair) => pair,
                        Err(err) => {
                            done(Err(err));
                            return;
                        }
                    },
                };
                if red_first {
                    for px in pixels.data.as_chunks_mut::<{ pixels::BYTES }>().0 {
                        px.swap(0, 2);
                    }
                }
                for px in pixels.data.as_chunks_mut::<{ pixels::BYTES }>().0 {
                    px[3] = 0xff;
                }
                out.push((screen, pixels));
            }
            done(Ok(out));
        });
    }

    /// Answer a `screenshot` request.
    ///
    /// # Errors
    /// The action is not one of [`ACTIONS`].
    pub fn request(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let started = latency::started_of(args);
        let action = args.get("action").and_then(Value::as_str).unwrap_or_default();
        let open = self.0.overlay.is_open();
        Ok(match action {
            "screen" => json!({"open": self.freeze(Then::Screen, started)}),
            "window" => json!({"open": self.freeze(Then::Window, started)}),
            "selection" if open => {
                self.cancel();
                json!({"open": false})
            }
            "selection" => json!({"open": self.freeze(Then::Select(Mode::Region), started)}),
            "toolbar" if self.0.recording.borrow().is_some() => {
                self.stop_recording();
                json!({"open": false, "recording": false})
            }
            "toolbar" if open => {
                self.cancel();
                json!({"open": false})
            }
            "toolbar" => json!({"open": self.freeze(Then::Toolbar, started)}),
            "stop" => json!({"open": false, "recording": self.stop_recording()}),
            "status" => self.status(),
            other => {
                let shown = neodesk_core::pyrepr::string(other);
                return Err(format!("screenshot: unknown action {shown} ({})", ACTIONS.join(", ")));
            }
        })
    }

    fn status(&self) -> Value {
        json!({
            "open": self.0.overlay.is_open(),
            "recording": self.0.recording.borrow().as_ref().map(|r| r.recording.path.to_string_lossy().into_owned()),
            "captures": self.0.captures.get(),
            "on_gpu": self.0.on_gpu.get(),
            "spares": self.0.client.borrow().as_ref().map_or(0, Client::spares),
            "urged": self.0.client.borrow().as_ref().map_or(0, Client::urged),
            "windows_alone": self.0.windows_alone.get(),
            "saved": self.0.saved.borrow().iter().cloned().collect::<Vec<_>>(),
            "problem": self.0.problem.borrow().clone(),
            "clipboard": self.0.offered.borrow().as_ref().map(|(_, path)| path.to_string_lossy().into_owned()),
            "thumbnail": self.0.thumbnail.path().map(|p| p.to_string_lossy().into_owned()),
            "frozen": self.0.frozen.borrow().is_some(),
            "shown": self.0.overlay.is_shown(),
        })
    }

    /// Copy the screen now and then do `then`; whether a surface will open (false when one is being made already).
    fn freeze(&self, then: Then, started: Option<f64>) -> bool {
        if self.0.freezing.get() {
            return false;
        }
        let capture = {
            let client = self.client();
            let Some(client) = client.as_ref() else {
                self.fail("the screen cannot be copied (no connection to the compositor)");
                return false;
            };
            if self.0.thumbnail.is_shown() {
                // the last thumbnail must not be in this picture: it goes, and the compositor has taken that in
                self.0.thumbnail.hide();
                if let Some(display) = gdk::Display::default() {
                    display.sync();
                }
            }
            crate::trace::mark("screenshot: copy asked");
            client.capture()
        };
        self.0.freezing.set(true);
        self.0.captures.set(self.0.captures.get() + 1);
        let when = glib::DateTime::now_local().ok();
        let screens = overlay::screens();
        let scene = gio::spawn_blocking(windows::ask);
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let shots = capture.await;
            crate::trace::mark("screenshot: the screen copied");
            let scene = scene.await.unwrap_or_default();
            crate::trace::mark("screenshot: the windows known");
            this.0.freezing.set(false);
            match shots {
                Ok(shots) => this.frozen(shots, screens, scene, when, then, started),
                Err(problem) => this.fail(&problem),
            }
        });
        matches!(then, Then::Select(_) | Then::Toolbar)
    }

    fn fail(&self, problem: &str) {
        warn(problem);
        self.0.problem.replace(Some(problem.to_owned()));
    }

    fn frozen(
        &self,
        shots: Vec<wayland::Shot>,
        screens: Vec<Screen>,
        scene: Scene,
        when: Option<glib::DateTime>,
        then: Then,
        started: Option<f64>,
    ) {
        let mut kept = Vec::new();
        let mut frames = Vec::new();
        let mut pictures = Vec::new();
        let mut shots = shots;
        let mut on_gpu = true;
        for screen in screens {
            let Some(shot) = shots.iter().position(|s| s.output == screen.name) else { continue };
            let picture = shots.swap_remove(shot).picture;
            let screen = screen.with_picture(picture.size());
            let still = match picture {
                Picture::Gpu { buffer, layout } => match gpu_texture(&buffer) {
                    Ok(texture) => {
                        pictures.push((screen.clone(), texture));
                        Still::Gpu { buffer, layout }
                    }
                    Err(problem) => {
                        // GTK cannot show this buffer: read it back (this once) and copy into memory from now on
                        warn(&problem);
                        if let Some(client) = self.0.client.borrow().as_ref() {
                            client.refuse_gpu();
                        }
                        match wayland::read_back(&buffer, layout) {
                            Ok((pixels, red_first)) => {
                                on_gpu = false;
                                memory_still(&screen, pixels, red_first, &mut pictures)
                            }
                            Err(problem) => return self.fail(&problem),
                        }
                    }
                },
                Picture::Memory { pixels, red_first } => {
                    on_gpu = false;
                    memory_still(&screen, pixels, red_first, &mut pictures)
                }
            };
            frames.push(still);
            kept.push(screen);
        }
        drop(shots);
        self.0.on_gpu.set(Some(on_gpu && !kept.is_empty()));
        crate::trace::mark("screenshot: textures made");
        let Some(when) = when else { return self.fail("the time of the capture is not known") };
        if kept.is_empty() {
            return self.fail("no output GTK knows was copied");
        }
        let frozen = Frozen { screens: kept.clone(), frames, scene: scene.clone(), when };
        self.0.frozen.replace(Some(frozen));
        let mut selection = Selection::new(Mode::Region, Goal::Picture, kept, scene);
        selection.all_screens = self.0.all_screens.get();
        match then {
            Then::Screen => {
                selection.set_mode(Mode::Screen, Goal::Picture);
                if let Some(taken) = selection.confirm() {
                    self.take(taken, Goal::Picture);
                }
            }
            Then::Window => {
                // the focused window, wherever the pointer is
                selection.set_mode(Mode::Window, Goal::Picture);
                selection.pointer = None;
                if let Some(taken) = selection.confirm() {
                    self.take(taken, Goal::Picture);
                } else {
                    self.0.frozen.replace(None);
                    self.fail("no focused window on screen to capture");
                }
            }
            Then::Select(mode) => {
                selection.set_mode(mode, Goal::Picture);
                self.show(&pictures, selection, false, started);
            }
            Then::Toolbar => {
                let (mode, goal) = self.0.last_mode.get();
                selection.set_mode(mode, goal);
                if mode == Mode::Region {
                    selection.region = self.0.last_region.get().or_else(|| overlay::default_region(&selection));
                }
                self.0.overlay.toolbar().show_sound(&self.0.sound.borrow());
                self.show(&pictures, selection, true, started);
            }
        }
    }

    fn show(&self, pictures: &[(Screen, gdk::Texture)], selection: Selection, toolbar: bool, started: Option<f64>) {
        let opened = self.0.overlay.open(pictures, selection, toolbar);
        crate::trace::mark("screenshot: the overlay presented");
        if let Some(window) = opened {
            self.0.latency.watch(LATENCY_KIND, &window, started);
        }
    }

    fn cancel(&self) {
        self.remember_choices();
        self.0.overlay.close();
        self.0.frozen.replace(None);
    }

    /// What the toolbar showed is what the next one starts with: its mode, its region, its screens.
    fn remember_choices(&self) {
        if !self.0.overlay.is_open() {
            return;
        }
        if let Some(region) = self.0.overlay.region() {
            self.0.last_region.set(Some(region));
        }
        if let Some((mode, goal, all_screens)) = self.0.overlay.toolbar_choices() {
            self.0.last_mode.set((mode, goal));
            self.0.all_screens.set(all_screens);
        }
    }

    /// The overlay chose `taken` (or a key took it directly).
    fn take(&self, taken: Taken, goal: Goal) {
        self.remember_choices();
        if self.0.overlay.is_open() {
            self.0.overlay.close();
            if let Some(display) = gdk::Display::default() {
                display.sync(); // the overlay is off the screen before a recording copies it
            }
        }
        let Some(frozen) = self.0.frozen.take() else { return };
        match (goal, taken) {
            (Goal::Picture, Taken::Window { address, frame }) => self.save_window(frozen, address, frame),
            (Goal::Picture, taken) => self.save_picture(frozen, taken),
            (Goal::Video, Taken::Window { frame, .. }) => self.start_recording(frozen, Taken::Area(frame)),
            (Goal::Video, taken) => self.start_recording(frozen, taken),
        }
    }

    /// The window `address` alone, as on macOS: copied by itself (Hyprland's toplevel export), so whatever overlaps
    /// it on screen is not in its picture. Where the compositor cannot copy one window (Sway, the test compositor),
    /// its frame is cut from the frozen screen.
    fn save_window(&self, frozen: Frozen, address: String, frame: Area) {
        let copied = self.client().as_ref().map(|client| client.capture_window(&address));
        let Some(copied) = copied else {
            return self.fail("the window cannot be copied (no connection to the compositor)");
        };
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match copied.await {
                Ok(shot) => {
                    this.0.windows_alone.set(this.0.windows_alone.get() + 1);
                    let Picture::Memory { pixels, red_first } = shot.picture else {
                        return this.fail("the window was copied where it cannot be read");
                    };
                    let taken = Taken::Window { address, frame };
                    this.save_parts(frozen, vec![(None, taken)], Some(pixels::opaque(pixels, red_first)));
                }
                Err(WindowCopy::Unsupported) => this.save_picture(frozen, Taken::Window { address, frame }),
                Err(WindowCopy::Failed(problem)) => this.fail(&format!("the window was not copied: {problem}")),
            }
        });
    }

    /// Cut, save and copy the picture on the worker (each screen's when every screen is taken); then the thumbnail.
    fn save_picture(&self, frozen: Frozen, taken: Taken) {
        let parts = frozen.parts(taken);
        self.save_parts(frozen, parts, None);
    }

    /// Save each of `parts` (its number among the key's pictures, or None for the one picture; what it takes) as a
    /// file of its own: cut from the frozen screen on the worker, or `window` when given (the window copied alone).
    /// The clipboard and the thumbnail get the pointer's screen's picture (the one picture when there is one).
    fn save_parts(&self, frozen: Frozen, parts: Vec<(Option<usize>, Taken)>, window: Option<Pixels>) {
        let pointer = Selection::new(Mode::Screen, Goal::Picture, frozen.screens.clone(), frozen.scene.clone())
            .pointer_screen()
            .map(|s| s.name.clone());
        let shown = parts
            .iter()
            .position(|(_, taken)| matches!(taken, Taken::Screen(s) if Some(s) == pointer.as_ref()))
            .filter(|_| parts.len() > 1)
            .unwrap_or(0);
        let monitor = parts.get(shown).and_then(|(_, taken)| monitor_of(&frozen, taken));
        let scale = scale_of(&frozen, monitor.as_deref());
        let folder = save::folder(&self.0.home);
        let name = save::name_at(save::PICTURE_PREFIX, &frozen.when, save::PICTURE_EXTENSION);
        let (sender, receiver) = futures_channel::oneshot::channel();
        let work = move || {
            let result = save_each(frozen, &parts, window, &Saving { folder, name, shown, scale });
            let _ = sender.send(result); // the process is ending: nothing waits for it
        };
        if let Err(err) = self.0.worker.push(work) {
            return self.fail(&format!("the picture could not be saved: {err}"));
        }
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match receiver.await {
                Ok(Ok((paths, png, small))) => {
                    for (index, path) in paths.iter().enumerate() {
                        if index != shown {
                            this.note_saved(path);
                        }
                    }
                    if let Some(path) = paths.get(shown) {
                        this.saved(path, png, &small, monitor.as_deref());
                    }
                }
                Ok(Err(problem)) => this.fail(&problem),
                Err(_) => this.fail("the picture was not saved"),
            }
            crate::memory::settle(); // the full pictures and the cuts are freed
        });
    }

    fn offer_clipboard(&self, path: &Path, png: glib::Bytes) {
        let id = self.0.next_offer.get();
        self.0.next_offer.set(id + 1);
        let offered = self.client().as_ref().map(|client| client.offer(id, save::PNG_MIME, png));
        match offered {
            Some(Ok(())) => {
                self.0.offered.replace(Some((id, path.to_path_buf())));
            }
            Some(Err(problem)) => warn(&problem),
            None => warn("the picture is not on the clipboard: no connection to the compositor"),
        }
    }

    fn saved(&self, path: &Path, png: glib::Bytes, small: &Pixels, monitor: Option<&str>) {
        self.note_saved(path);
        self.offer_clipboard(path, png);
        let monitor = monitor.and_then(crate::ui::layer::monitor_named);
        self.0.thumbnail.show(small, path, monitor.as_ref());
    }

    fn note_saved(&self, path: &Path) {
        let mut saved = self.0.saved.borrow_mut();
        if saved.len() == SAVED_KEPT {
            saved.pop_front();
        }
        saved.push_back(path.to_string_lossy().into_owned());
        self.0.problem.replace(None);
    }

    /// Swiped away: the file goes, and the clipboard lets go of it if it still holds it.
    fn discard(&self, path: &Path) {
        if let Err(err) = std::fs::remove_file(path) {
            warn(&format!("{} was not deleted: {err}", path.display()));
        }
        let ours = self.0.offered.borrow().as_ref().is_some_and(|(_, offered)| offered == path);
        if ours
            && let Some((id, _)) = self.0.offered.take()
            && let Some(client) = self.client().as_ref()
        {
            client.withdraw(id);
        }
        self.0.saved.borrow_mut().retain(|p| Path::new(p) != path);
    }

    fn remember_sound(&self, name: &str) {
        if Sound::named(name).is_none() {
            return;
        }
        self.0.sound.replace(name.to_owned());
        let path = self.0.config_file.clone();
        let changed = config::load(&path)
            .and_then(|c| c.with_value("screenshots", "sound", &config::Value::Str(name.to_owned())));
        match changed {
            Ok(changed) => {
                if let Err(err) = config::write(&changed, &path) {
                    warn(&format!("the sound is not remembered: {err}"));
                }
            }
            Err(err) => warn(&format!("the sound is not remembered: {err}")),
        }
    }

    fn start_recording(&self, frozen: Frozen, taken: Taken) {
        if self.0.recording.borrow().is_some() {
            return;
        }
        let pointer = Selection::new(Mode::Screen, Goal::Video, frozen.screens.clone(), frozen.scene.clone())
            .pointer_screen()
            .map(|s| s.name.clone());
        let target = match &taken {
            Taken::Screen(name) => Target::Output(name.clone()),
            Taken::AllScreens => match pointer {
                Some(name) => Target::Output(name),
                None => return self.fail("no screen to record"),
            },
            Taken::Area(area) | Taken::Window { frame: area, .. } => Target::Area(*area),
            Taken::Lasso(_) => return self.fail("a freehand selection cannot be recorded"),
        };
        let shown = match (&target, taken) {
            (Target::Output(name), _) => Taken::Screen(name.clone()),
            (Target::Area(_), taken) => taken,
        };
        let monitor = monitor_of(&frozen, &shown);
        let scale = scale_of(&frozen, monitor.as_deref());
        let folder = save::folder(&self.0.home);
        let name = save::name_at(save::RECORDING_PREFIX, &frozen.when, save::RECORDING_EXTENSION);
        let sound = Sound::named(&self.0.sound.borrow()).unwrap_or(Sound::None);
        let path = match save::free_path(&folder, &name) {
            Ok(path) => path,
            Err(err) => return self.fail(&err.to_string()),
        };
        match Recording::start(path.clone(), &target, sound, self.state_file()) {
            Ok(recording) => {
                let picture = self.recording_thumbnail(frozen, shown, scale);
                self.0.recording.replace(Some(Recorded { recording, picture, monitor }));
                let weak = Rc::downgrade(&self.0);
                glib::timeout_add_local_once(record::START_CHECK, move || {
                    if let Some(inner) = weak.upgrade() {
                        Self(inner).check_recording();
                    }
                });
            }
            Err(problem) => self.fail(&problem),
        }
    }

    /// The recording's thumbnail, cut from the frozen screen on the worker (off the main loop: a picture on the GPU is
    /// read back for it); the stop waits for it.
    fn recording_thumbnail(
        &self,
        frozen: Frozen,
        taken: Taken,
        scale: f64,
    ) -> Option<futures_channel::oneshot::Receiver<Result<Pixels, String>>> {
        let (sender, receiver) = futures_channel::oneshot::channel();
        let work = move || {
            let mut frozen = frozen;
            let _ = sender.send(frozen.cut(&taken).map(|p| thumbnail::picture_for(&p, scale))); // stopped: unused
        };
        match self.0.worker.push(work) {
            Ok(_) => Some(receiver),
            Err(err) => {
                warn(&format!("the recording has no thumbnail: {err}"));
                None
            }
        }
    }

    /// A recorder that ended at once could not record: say so, and the bar stops showing it.
    fn check_recording(&self) {
        let ended = self.0.recording.borrow_mut().as_mut().and_then(|r| r.recording.ended());
        if let Some(status) = ended
            && let Some(recorded) = self.0.recording.take()
        {
            recorded.recording.stop();
            let path = recorded.recording.path.clone();
            let _ = std::fs::remove_file(&path); // nothing worth keeping was made
            self.fail(&format!("the recording could not start ({status})"));
        }
    }

    /// Stop the recording; whether one was under way. Its file is finished on a worker, then its thumbnail shows.
    fn stop_recording(&self) -> bool {
        let Some(recorded) = self.0.recording.take() else { return false };
        recorded.recording.stop();
        let Recorded { recording, picture, monitor } = recorded;
        let finished = gio::spawn_blocking(move || recording.finish());
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match finished.await {
                Ok(Ok(path)) => {
                    this.note_saved(&path);
                    let picture = match picture {
                        Some(cut) => cut.await.unwrap_or_else(|_| Err("it was not cut".to_owned())),
                        None => Err("it was not cut".to_owned()),
                    };
                    match picture {
                        Ok(picture) => {
                            let monitor = monitor.as_deref().and_then(crate::ui::layer::monitor_named);
                            this.0.thumbnail.show(&picture, &path, monitor.as_ref());
                        }
                        Err(problem) => warn(&format!("the recording has no thumbnail: {problem}")),
                    }
                    crate::memory::settle(); // the frozen pictures are freed
                }
                Ok(Err(problem)) => this.fail(&problem),
                Err(_) => this.fail("the recording was not finished"),
            }
        });
        true
    }
}

/// A frozen picture drawn once through `renderer` from memory, with the toolbar's glass over it where GTK blurs what
/// is behind it itself (a compositor without background effects: the first frame compiled the blur, 56 ms in the test
/// compositor).
fn rehearse_pictures(renderer: &gtk::gsk::Renderer) {
    let tiny = gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::B8g8r8x8, &glib::Bytes::from_static(&[0, 0, 0, 0]), 4);
    let node = gtk::gsk::TextureNode::new(&tiny, &gtk::graphene::Rect::new(0.0, 0.0, 1.0, 1.0));
    crate::ui::rehearse::ahead(renderer, node.upcast_ref(), None);
    let bounds = gtk::graphene::Rect::new(0.0, 0.0, REHEARSAL_BLURRED, REHEARSAL_BLURRED);
    let backdrop = gtk::gsk::TextureNode::new(&tiny, &bounds);
    let blurred = gtk::gsk::BlurNode::new(&backdrop, REHEARSAL_BLUR_PX);
    let clipped =
        gtk::gsk::RoundedClipNode::new(&blurred, &gtk::gsk::RoundedRect::from_rect(bounds, REHEARSAL_BLURRED / 4.0));
    crate::ui::rehearse::ahead(renderer, clipped.upcast_ref(), None);
}

/// Where and how the pictures of one capture are saved.
struct Saving {
    folder: PathBuf,
    /// The key's file name (numbered for each of several pictures).
    name: String,
    /// Which picture is the clipboard's and the thumbnail's, and the thumbnail's scale.
    shown: usize,
    scale: f64,
}

/// Cut and write every part (on the worker): the files, and the shown picture's PNG and thumbnail picture.
fn save_each(
    mut frozen: Frozen,
    parts: &[(Option<usize>, Taken)],
    mut window: Option<Pixels>,
    saving: &Saving,
) -> Result<(Vec<PathBuf>, glib::Bytes, Pixels), String> {
    let mut paths = Vec::new();
    let mut kept = None;
    for (index, (number, taken)) in parts.iter().enumerate() {
        let picture = match window.take() {
            Some(picture) => picture,
            None => frozen.cut(taken)?,
        };
        let small = (index == saving.shown).then(|| thumbnail::picture_for(&picture, saving.scale));
        let png = save::png(picture)?;
        let file = number.map_or_else(|| saving.name.clone(), |n| save::numbered(&saving.name, n));
        let path = save::free_path(&saving.folder, &file).map_err(|err| err.to_string())?;
        save::write_new(&path, &png).map_err(|err| format!("cannot save {}: {err}", path.display()))?;
        if let Some(small) = small {
            kept = Some((png, small));
        }
        paths.push(path);
    }
    drop(frozen); // the full pictures go as soon as every cut is made
    let (png, small) = kept.ok_or_else(|| "nothing was saved".to_owned())?;
    Ok((paths, png, small))
}

/// The DMA-BUF layouts GTK shows (DRM fourccs and modifiers; none: pictures are copied into memory).
fn shown_layouts() -> Vec<(u32, u64)> {
    let Some(display) = gdk::Display::default() else { return Vec::new() };
    let formats = display.dmabuf_formats();
    (0..formats.n_formats()).map(|index| formats.format(index)).collect()
}

/// `buffer` as GTK's texture on the default display.
fn gpu_texture(buffer: &gpu::Dmabuf) -> Result<gdk::Texture, String> {
    let display = gdk::Display::default().ok_or_else(|| "no display to show the screen on".to_owned())?;
    gpu::texture(buffer, &display)
}

/// `pixels` copied in memory as `screen`'s frozen picture: the copied pixels themselves become the texture's and the
/// cut's (shared, not copied).
fn memory_still(screen: &Screen, pixels: Pixels, red_first: bool, pictures: &mut Vec<(Screen, gdk::Texture)>) -> Still {
    let (width, height) = (pixels.width, pixels.height);
    let data = glib::Bytes::from_owned(pixels.data);
    if let (Ok(w), Ok(h)) = (i32::try_from(width), i32::try_from(height)) {
        let stride = usize::try_from(width).unwrap_or(0) * pixels::BYTES;
        // in the compositor's own order: GTK shows either
        let format = if red_first { gdk::MemoryFormat::R8g8b8x8 } else { gdk::MemoryFormat::B8g8r8x8 };
        pictures.push((screen.clone(), gdk::MemoryTexture::new(w, h, format, &data, stride).upcast()));
    }
    Still::Memory { width, height, data, red_first }
}

/// The scale of the output called `monitor` (1 when it is not known).
fn scale_of(frozen: &Frozen, monitor: Option<&str>) -> f64 {
    frozen.screens.iter().find(|s| Some(s.name.as_str()) == monitor).map_or(1.0, |s| s.scale)
}

/// The output the thumbnail of `taken` floats on: the one it is mostly on (the pointer's for a whole screen).
fn monitor_of(frozen: &Frozen, taken: &Taken) -> Option<String> {
    let point = match taken {
        Taken::Screen(name) => return Some(name.clone()),
        Taken::AllScreens => None,
        Taken::Area(area) | Taken::Window { frame: area, .. } => {
            Some((area.x + area.width / 2.0, area.y + area.height / 2.0))
        }
        Taken::Lasso(points) => Area::around(points).map(|a| (a.x + a.width / 2.0, a.y + a.height / 2.0)),
    };
    let selection = Selection::new(Mode::Screen, Goal::Picture, frozen.screens.clone(), frozen.scene.clone());
    let screen = match point {
        Some((x, y)) => selection.screen_at(x, y),
        None => selection.pointer_screen(),
    };
    screen.map(|s| s.name.clone())
}

/// One-shot runtime marker consumed by `neodesk-view` so clicking a screenshot thumbnail opens directly in Markup mode.
const VIEWER_MARKUP_REQUEST: &str = "neodesk-view-markup.txt";

fn request_viewer_markup(path: &Path) {
    let Ok(dirs) = neodesk_core::paths::resolve() else {
        return;
    };
    let Some(runtime_dir) = dirs.runtime_dir else {
        return;
    };
    let marker = runtime_dir.join(VIEWER_MARKUP_REQUEST);
    let _ = std::fs::write(&marker, path.to_string_lossy().as_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600));
    }
}

/// Open a saved capture: a picture in NeoDesk's image viewer (ready for Markup), a video in the default player.
fn open_file(path: &Path) {
    let target = path.to_string_lossy().into_owned();
    let is_picture = path.extension().is_some_and(|e| e == save::PICTURE_EXTENSION);
    let viewer = is_picture.then(|| gio_unix::DesktopAppInfo::new(VIEWER).and_then(|app| app.filename())).flatten();
    if viewer.is_some() {
        request_viewer_markup(path);
    }
    let opened = match viewer {
        Some(entry) => neodesk_core::launching::launch_app(
            &entry.to_string_lossy(),
            &mut neodesk_core::launching::spawn_here,
            &[target],
        ),
        None => neodesk_core::launching::open_target(&target, &mut neodesk_core::launching::spawn_here),
    };
    if let Err(err) = opened {
        warn(&format!("{} could not be opened: {err}", path.display()));
        neodesk_core::launching::tell_not_opened_in_background(err);
    }
}
