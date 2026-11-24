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

pub mod keys;
pub mod overlay;
pub mod pixels;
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
use self::pixels::{Area, Frame, Pixels, Screen};
use self::record::{Recording, Sound, Target};
use self::select::{Goal, Mode, Selection, Taken};
use self::thumbnail::{Hooks as ThumbnailHooks, Thumbnail};
use self::wayland::Client;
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

/// The screen at the key: the outputs, their pictures (shared with GTK's textures, not copied), the scene, the time.
#[derive(Clone)]
struct Frozen {
    screens: Vec<Screen>,
    frames: Vec<(u32, u32, glib::Bytes, bool)>,
    scene: Scene,
    when: glib::DateTime,
}

impl Frozen {
    fn frames(&self) -> Vec<Frame<'_>> {
        self.frames
            .iter()
            .map(|(width, height, data, red_first)| Frame {
                width: *width,
                height: *height,
                data,
                red_first: *red_first,
            })
            .collect()
    }

    /// The picture of `taken` (None: it is on no output).
    fn cut(&self, taken: &Taken) -> Option<Pixels> {
        let (area, outline) = match taken {
            Taken::Screen(name) => {
                let s = self.screens.iter().find(|s| s.name == *name)?;
                (Area { x: s.x, y: s.y, width: s.width, height: s.height }, None)
            }
            Taken::AllScreens => (bounds(&self.screens)?, None),
            Taken::Area(area) => (*area, None),
            Taken::Lasso(points) => (Area::around(points)?, Some(points.as_slice())),
        };
        pixels::compose(&self.screens, &self.frames(), &area, outline)
    }
}

/// The rectangle around every output.
fn bounds(screens: &[Screen]) -> Option<Area> {
    let corners: Vec<(f64, f64)> = screens.iter().flat_map(|s| [(s.x, s.y), (s.x + s.width, s.y + s.height)]).collect();
    Area::around(&corners)
}

/// A recording under way, and the thumbnail it will show.
struct Recorded {
    recording: Recording,
    picture: Option<Pixels>,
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
        let (open, discard) = (Rc::downgrade(&self.0), Rc::downgrade(&self.0));
        self.0.thumbnail.set_hooks(ThumbnailHooks {
            open: Box::new(move |path| {
                if open.upgrade().is_some() {
                    open_file(path);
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
        steps.push(Box::new(move || {
            crate::trace::startup("warm-up: screenshots");
            this.client();
        }));
        let this = self.clone();
        steps.push(Box::new(move || this.0.overlay.prepare()));
        let this = self.clone();
        steps.push(Box::new(move || this.0.thumbnail.prepare()));
        let this = self.clone();
        steps.push(Box::new(move || this.rehearse()));
        steps
    }

    /// Draw the toolbar and a frozen picture once, offscreen, through a surface's renderer (GTK's GL pipelines for
    /// them are made now, not at the first key).
    fn rehearse(&self) {
        let Some(renderer) = self.0.thumbnail.window().renderer() else { return };
        let toolbar = self.0.overlay.toolbar().widget().clone();
        let _ = toolbar.measure(gtk::Orientation::Horizontal, -1);
        let always: Rc<dyn Fn() -> bool> = Rc::new(|| true);
        for step in crate::ui::rehearse::steps(&renderer, &toolbar, &always) {
            step();
        }
        // the frozen picture is a texture node, one texel to a device pixel
        let tiny =
            gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::B8g8r8x8, &glib::Bytes::from_static(&[0, 0, 0, 0]), 4);
        let node = gtk::gsk::TextureNode::new(&tiny, &gtk::graphene::Rect::new(0.0, 0.0, 1.0, 1.0));
        let _ = renderer.render_texture(&node, None);
    }

    fn client(&self) -> std::cell::Ref<'_, Option<Client>> {
        // a connection the compositor ended (it restarted, or closed it) is made again at the next key
        let gone = self.0.client.borrow().as_ref().is_some_and(|client| !client.is_alive());
        if gone {
            self.0.client.replace(None);
        }
        if self.0.client.borrow().is_none() {
            match Client::start() {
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
        for screen in screens {
            let Some(shot) = shots.iter().position(|s| s.output == screen.name) else { continue };
            // the copied pixels themselves become the texture's and the cut's (shared, not copied)
            let wayland::Shot { pixels, red_first, .. } = shots.swap_remove(shot);
            let (width, height) = (pixels.width, pixels.height);
            let bytes = glib::Bytes::from_owned(pixels.data);
            if let (Ok(w), Ok(h)) = (i32::try_from(width), i32::try_from(height)) {
                let stride = usize::try_from(width).unwrap_or(0) * pixels::BYTES;
                // in the compositor's own order: GTK shows either
                let format = if red_first { gdk::MemoryFormat::R8g8b8x8 } else { gdk::MemoryFormat::B8g8r8x8 };
                let texture: gdk::Texture = gdk::MemoryTexture::new(w, h, format, &bytes, stride).upcast();
                pictures.push((screen.clone(), texture));
            }
            frames.push((width, height, bytes, red_first));
            kept.push(screen);
        }
        drop(shots);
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
        match goal {
            Goal::Picture => self.save_picture(frozen, taken),
            Goal::Video => self.start_recording(&frozen, &taken),
        }
    }

    /// Cut, save and copy the picture on the worker; then the thumbnail.
    fn save_picture(&self, frozen: Frozen, taken: Taken) {
        let monitor = monitor_of(&frozen, &taken);
        let scale = scale_of(&frozen, monitor.as_deref());
        let folder = save::folder(&self.0.home);
        let name = save::name_at(save::PICTURE_PREFIX, &frozen.when, save::PICTURE_EXTENSION);
        let (sender, receiver) = futures_channel::oneshot::channel();
        let work = move || {
            let result = (|| -> Result<(PathBuf, glib::Bytes, Pixels), String> {
                let picture = frozen.cut(&taken).ok_or_else(|| "the selection is on no screen".to_owned())?;
                drop(frozen); // the full pictures go as soon as the cut is made
                let small = thumbnail::picture_for(&picture, scale);
                let png = save::png(picture)?;
                let path = save::free_path(&folder, &name).map_err(|err| err.to_string())?;
                save::write_new(&path, &png).map_err(|err| format!("cannot save {}: {err}", path.display()))?;
                Ok((path, png, small))
            })();
            let _ = sender.send(result); // the process is ending: nothing waits for it
        };
        if let Err(err) = self.0.worker.push(work) {
            return self.fail(&format!("the picture could not be saved: {err}"));
        }
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match receiver.await {
                Ok(Ok((path, png, small))) => this.saved(&path, png, &small, monitor.as_deref()),
                Ok(Err(problem)) => this.fail(&problem),
                Err(_) => this.fail("the picture was not saved"),
            }
            crate::memory::settle(); // the full pictures and the cut are freed
        });
    }

    fn saved(&self, path: &Path, png: glib::Bytes, small: &Pixels, monitor: Option<&str>) {
        self.note_saved(path);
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

    fn start_recording(&self, frozen: &Frozen, taken: &Taken) {
        if self.0.recording.borrow().is_some() {
            return;
        }
        let pointer = Selection::new(Mode::Screen, Goal::Video, frozen.screens.clone(), frozen.scene.clone())
            .pointer_screen()
            .map(|s| s.name.clone());
        let target = match taken {
            Taken::Screen(name) => Target::Output(name.clone()),
            Taken::AllScreens => match pointer {
                Some(name) => Target::Output(name),
                None => return self.fail("no screen to record"),
            },
            Taken::Area(area) => Target::Area(*area),
            Taken::Lasso(_) => return self.fail("a freehand selection cannot be recorded"),
        };
        let monitor = monitor_of(frozen, taken);
        let scale = scale_of(frozen, monitor.as_deref());
        let picture = frozen.cut(taken).map(|p| thumbnail::picture_for(&p, scale));
        let folder = save::folder(&self.0.home);
        let name = save::name_at(save::RECORDING_PREFIX, &frozen.when, save::RECORDING_EXTENSION);
        let sound = Sound::named(&self.0.sound.borrow()).unwrap_or(Sound::None);
        let path = match save::free_path(&folder, &name) {
            Ok(path) => path,
            Err(err) => return self.fail(&err.to_string()),
        };
        match Recording::start(path, &target, sound, self.state_file()) {
            Ok(recording) => {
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
                    if let Some(picture) = picture {
                        let monitor = monitor.as_deref().and_then(crate::ui::layer::monitor_named);
                        this.0.thumbnail.show(&picture, &path, monitor.as_ref());
                    }
                }
                Ok(Err(problem)) => this.fail(&problem),
                Err(_) => this.fail("the recording was not finished"),
            }
        });
        true
    }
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
        Taken::Area(area) => Some((area.x + area.width / 2.0, area.y + area.height / 2.0)),
        Taken::Lasso(points) => Area::around(points).map(|a| (a.x + a.width / 2.0, a.y + a.height / 2.0)),
    };
    let selection = Selection::new(Mode::Screen, Goal::Picture, frozen.screens.clone(), frozen.scene.clone());
    let screen = match point {
        Some((x, y)) => selection.screen_at(x, y),
        None => selection.pointer_screen(),
    };
    screen.map(|s| s.name.clone())
}

/// Open a saved capture: a picture in NeoDesk's image viewer, a video in the default player.
fn open_file(path: &Path) {
    let target = path.to_string_lossy().into_owned();
    let is_picture = path.extension().is_some_and(|e| e == save::PICTURE_EXTENSION);
    let viewer = is_picture.then(|| gio_unix::DesktopAppInfo::new(VIEWER).and_then(|app| app.filename())).flatten();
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
    }
}
