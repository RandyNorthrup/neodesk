// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass GTK 4 Camera & Photo Booth window (`org.neodesk.Camera`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, launching};

use crate::capture::{
    CameraDevice, CameraStream, FRAME_H, FRAME_W, PhotoFilter, discover_cameras, list_captures, photos_dir,
    process_frame, save_photo, unique_capture_path, videos_dir,
};

const DEFAULT_WIDTH: i32 = 900;
const DEFAULT_HEIGHT: i32 = 680;
const FRAME_POLL_MS: u64 = 33;
/// How long the capture flash stays visible.
const FLASH_DURATION: Duration = Duration::from_millis(140);
/// How long a toast stays visible before it hides itself.
const TOAST_HIDE_DELAY: Duration = Duration::from_millis(2400);
const FILMSTRIP_LIMIT: usize = 20;
const TIMER_OPTIONS: [(&str, u32); 4] = [("Off", 0), ("3s", 3), ("5s", 5), ("10s", 10)];

const CSS: &str = r"
window.camera-app { background: #140c0f; color: #f5e0dc; }

.camera-stage {
    background: #0b0608;
    border: 1px solid rgba(183, 110, 121, 0.28);
    border-radius: 18px;
    margin: 12px 16px 8px 16px;
}
.camera-countdown {
    font-size: 72pt; font-weight: bold; color: #fff6f4;
    text-shadow: 0 6px 24px rgba(0, 0, 0, 0.75);
}
.camera-toast {
    background: rgba(24, 14, 18, 0.90); color: #f8ebe8;
    border: 1px solid rgba(183, 110, 121, 0.48); border-radius: 999px;
    padding: 6px 16px; margin-bottom: 16px; font-size: 9.5pt; font-weight: 600;
}
.camera-flash { background: rgba(255, 255, 255, 0.88); }
.camera-empty-title { font-size: 14pt; font-weight: bold; color: #f5e0dc; }
.camera-empty-sub { font-size: 10pt; color: rgba(224, 191, 184, 0.68); }

.camera-controls { padding: 4px 16px 8px 16px; }
button.mode-pill {
    background: rgba(255, 255, 255, 0.06); color: #e8cbc5;
    border: 1px solid rgba(224, 191, 184, 0.16); border-radius: 999px;
    padding: 5px 16px; min-height: 30px; box-shadow: none; font-weight: 600;
}
button.mode-pill.active-mode {
    background: rgba(183, 110, 121, 0.36); border-color: #d4949f; color: #fff0ec;
}
button.shutter-btn {
    background: #d4949f; color: #160c0f;
    border: 4px solid rgba(248, 235, 232, 0.88); border-radius: 999px;
    min-width: 58px; min-height: 58px; padding: 0; box-shadow: none;
    font-size: 16pt; font-weight: bold;
}
button.shutter-btn:hover { background: #e2a8b2; color: #160c0f; }
button.filter-pill {
    background: rgba(255, 255, 255, 0.05); color: rgba(240, 212, 207, 0.82);
    border: 1px solid rgba(183, 110, 121, 0.20); border-radius: 999px;
    padding: 4px 12px; min-height: 26px; font-size: 9pt; box-shadow: none;
}
button.filter-pill.active-filter {
    background: rgba(183, 110, 121, 0.34); border-color: #d4949f; color: #fff0ec; font-weight: bold;
}

.camera-filmstrip {
    background: rgba(24, 14, 18, 0.88);
    border-top: 1px solid rgba(183, 110, 121, 0.22);
    padding: 8px 14px;
}
button.film-thumb {
    background: rgba(255, 255, 255, 0.06);
    border: 1px solid rgba(183, 110, 121, 0.28);
    border-radius: 10px;
    padding: 3px;
    min-width: 72px; min-height: 54px;
    box-shadow: none;
}
button.film-thumb:hover { border-color: #d4949f; background: rgba(183, 110, 121, 0.22); }
.film-empty { font-size: 9pt; color: rgba(224, 191, 184, 0.55); padding: 12px 4px; }

window.camera-app.density-compact .camera-stage { margin: 6px 8px 4px 8px; border-radius: 12px; }
window.camera-app.density-compact .camera-controls { padding: 4px 8px 4px 8px; }
window.camera-app.density-compact button.shutter-btn { min-width: 46px; min-height: 46px; }
window.camera-app.density-compact button.mode-pill { padding: 3px 12px; min-height: 26px; font-size: 9pt; }
window.camera-app.density-compact .camera-filmstrip { padding: 4px 8px; }
window.camera-app.density-compact .film-empty { padding: 4px 4px; font-size: 8.5pt; }
";

/// Intentional recording-indicator red kept outside `recolour()` so video recording remains
/// unmistakably red across every theme palette.
const RECORD_RED_CSS: &str = r#"
.camera-rec-pill {
    background: rgba(196, 36, 52, 0.90); color: #ffffff; font-weight: bold; font-size: 9.5pt;
    border-radius: 999px; padding: 4px 14px; margin: 14px;
    font-feature-settings: "tnum";
}
button.shutter-btn.video-mode { background: #dc4c5a; color: #ffffff; }
button.shutter-btn.video-mode:hover { background: var(--nd-danger, #e8737c); color: #ffffff; }
button.shutter-btn.recording {
    background: #c42434; border-radius: 16px; border-color: #ffccd2; color: #ffffff;
}
"#;

/// Install the unified NeoDesk app chrome and active theme-recoloured Camera CSS on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| "slate".to_owned(), |c| c.appearance.theme);
    let theme = theme_model::builtin(&theme_name).or_else(|_| theme_model::builtin("slate")).ok();
    let scheme = if theme.as_ref().is_some_and(|t| t.bg.luminance() > 0.4) {
        gtk::InterfaceColorScheme::Light
    } else {
        gtk::InterfaceColorScheme::Dark
    };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
    if let Some(theme) = theme.as_ref() {
        let chrome = gtk::CssProvider::new();
        chrome.load_from_string(&neodesk_css::render_app_chrome(theme));
        gtk::style_context_add_provider_for_display(display, &chrome, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let mut css = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    css.push_str(RECORD_RED_CSS);
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

const CAMERA_MENU_PATH: &str = "/org/neodesk/Camera/Menu";
const CAMERA_APP_ID: &str = "org.neodesk.Camera";
const CAMERA_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_Camera",
        items: &[
            MenuEntry::Action { id: 101, label: "Capture / Record", shortcut: Some(&["space"]) },
            MenuEntry::Action { id: 102, label: "Photo Mode", shortcut: None },
            MenuEntry::Action { id: 103, label: "Video Mode", shortcut: None },
            MenuEntry::Separator { id: 104 },
            MenuEntry::Action { id: 105, label: "Open Captures Folder", shortcut: None },
            MenuEntry::Action { id: 106, label: "Close", shortcut: Some(&["Control", "w"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_View",
        items: &[MenuEntry::Action { id: 201, label: "Mirror Preview", shortcut: None }],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    Photo,
    Video,
}

/// Top-level native Camera / Photo Booth window controller.
pub struct CameraWindow {
    window: gtk::ApplicationWindow,
    dirs: XdgDirs,
    cameras: RefCell<Vec<CameraDevice>>,
    selected_camera: Cell<usize>,
    demo_mode: Cell<bool>,
    mode: Cell<CaptureMode>,
    mirror: Cell<bool>,
    filter: Cell<PhotoFilter>,
    timer_seconds: Cell<u32>,
    recording_started: Cell<Option<Instant>>,
    countdown_source: RefCell<Option<glib::SourceId>>,
    stream: RefCell<Option<CameraStream>>,
    last_frame: RefCell<Option<Vec<u8>>>,

    viewfinder: gtk::Picture,
    stage_stack: gtk::Stack,
    countdown_lbl: gtk::Label,
    rec_pill: gtk::Label,
    flash_box: gtk::Box,
    toast_lbl: gtk::Label,
    toast_timer: RefCell<Option<glib::SourceId>>,
    photo_mode_btn: gtk::Button,
    video_mode_btn: gtk::Button,
    shutter_btn: gtk::Button,
    main_pane: gtk::Box,
    controls_top_row: gtk::Box,
    film_scroll: gtk::ScrolledWindow,
    filmstrip_box: gtk::Box,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

impl CameraWindow {
    /// Build and present NeoDesk Camera / Photo Booth.
    pub fn open(app: &gtk::Application, force_demo: bool) {
        let Ok(dirs) = paths::resolve() else {
            glib::g_warning!("neodesk-camera", "could not resolve XDG directories");
            return;
        };
        let cameras = if force_demo { Vec::new() } else { discover_cameras() };
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Camera")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .css_classes(["camera-app", APP_CHROME_CLASS])
            .build();

        let (header, cam_drop, mirror_btn, timer_drop, folder_btn) = build_header(&cameras);
        window.set_titlebar(Some(&header));

        let stage_parts = build_stage();
        let ctrl_parts = build_controls();
        let (film_scroll, filmstrip_box) = build_filmstrip();

        let main_pane =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).hexpand(true).vexpand(true).build();
        main_pane.append(&stage_parts.overlay);
        main_pane.append(&ctrl_parts.bar);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&main_pane);
        root.append(&ctrl_parts.filter_scroll);
        root.append(&film_scroll);
        window.set_child(Some(&root));

        let state = Rc::new(Self {
            window,
            dirs,
            cameras: RefCell::new(cameras),
            selected_camera: Cell::new(0),
            demo_mode: Cell::new(force_demo),
            mode: Cell::new(CaptureMode::Photo),
            mirror: Cell::new(true),
            filter: Cell::new(PhotoFilter::Normal),
            timer_seconds: Cell::new(0),
            recording_started: Cell::new(None),
            countdown_source: RefCell::new(None),
            stream: RefCell::new(None),
            last_frame: RefCell::new(None),
            viewfinder: stage_parts.viewfinder,
            stage_stack: stage_parts.stack,
            countdown_lbl: stage_parts.countdown_lbl,
            rec_pill: stage_parts.rec_pill,
            flash_box: stage_parts.flash_box,
            toast_lbl: stage_parts.toast_lbl,
            toast_timer: RefCell::new(None),
            photo_mode_btn: ctrl_parts.photo_mode_btn,
            video_mode_btn: ctrl_parts.video_mode_btn,
            shutter_btn: ctrl_parts.shutter_btn,
            main_pane,
            controls_top_row: ctrl_parts.top_row,
            film_scroll,
            filmstrip_box,
            menu_reg: RefCell::default(),
        });

        state.wire_signals(
            &cam_drop,
            &mirror_btn,
            &timer_drop,
            &folder_btn,
            &stage_parts.demo_btn,
            &ctrl_parts.filters,
        );
        state.wire_app_menu(&mirror_btn);
        state.wire_responsive();
        state.start_preview();
        state.refresh_filmstrip();
        state.start_frame_pump();
        state.window.present();
        neodesk_core::memory::settle();
    }

    fn wire_signals(
        self: &Rc<Self>,
        cam_drop: &gtk::DropDown,
        mirror_btn: &gtk::ToggleButton,
        timer_drop: &gtk::DropDown,
        folder_btn: &gtk::Button,
        demo_btn: &gtk::Button,
        filter_btns: &[(PhotoFilter, gtk::Button)],
    ) {
        let s = Rc::clone(self);
        cam_drop.connect_selected_notify(move |dd| {
            let idx = usize::try_from(dd.selected()).unwrap_or(0);
            if idx != s.selected_camera.get() && s.recording_started.get().is_none() {
                s.selected_camera.set(idx);
                s.start_preview();
            }
        });

        let s = Rc::clone(self);
        mirror_btn.connect_toggled(move |btn| s.mirror.set(btn.is_active()));

        let s = Rc::clone(self);
        timer_drop.connect_selected_notify(move |dd| {
            let idx = usize::try_from(dd.selected()).unwrap_or(0);
            s.timer_seconds.set(TIMER_OPTIONS.get(idx).map_or(0, |(_, secs)| *secs));
        });

        let s = Rc::clone(self);
        folder_btn.connect_clicked(move |_| s.open_captures_folder());

        let s = Rc::clone(self);
        demo_btn.connect_clicked(move |_| {
            s.demo_mode.set(true);
            s.start_preview();
        });

        let s = Rc::clone(self);
        self.photo_mode_btn.connect_clicked(move |_| s.set_mode(CaptureMode::Photo));
        let s = Rc::clone(self);
        self.video_mode_btn.connect_clicked(move |_| s.set_mode(CaptureMode::Video));
        let s = Rc::clone(self);
        self.shutter_btn.connect_clicked(move |_| s.trigger_shutter());

        let all_filters: Rc<Vec<(PhotoFilter, gtk::Button)>> = Rc::new(filter_btns.to_vec());
        for (filt, btn) in filter_btns {
            let f = *filt;
            let s = Rc::clone(self);
            let list = Rc::clone(&all_filters);
            btn.connect_clicked(move |_| {
                s.filter.set(f);
                for (item, b) in list.iter() {
                    if *item == f {
                        b.add_css_class("active-filter");
                    } else {
                        b.remove_css_class("active-filter");
                    }
                }
            });
        }

        let keys = gtk::EventControllerKey::new();
        let s = Rc::clone(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if matches!(key, gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter) {
                s.trigger_shutter();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape && s.recording_started.get().is_some() {
                s.stop_video_recording();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);

        let s = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            s.stop_stream();
            s.menu_reg.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }

    fn wire_app_menu(self: &Rc<Self>, mirror_btn: &gtk::ToggleButton) {
        let weak = Rc::downgrade(self);
        let mirror_ref = mirror_btn.clone();
        let reg = AppMenuRegistration::register(
            CAMERA_APP_ID,
            CAMERA_MENU_PATH,
            CAMERA_MENU,
            Rc::new(move |id| {
                let Some(this) = weak.upgrade() else { return };
                match id {
                    101 => this.trigger_shutter(),
                    102 => this.set_mode(CaptureMode::Photo),
                    103 => this.set_mode(CaptureMode::Video),
                    105 => this.open_captures_folder(),
                    106 => this.window.close(),
                    201 => mirror_ref.set_active(!mirror_ref.is_active()),
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn wire_responsive(self: &Rc<Self>) {
        let s = Rc::clone(self);
        let apply = move |w: i32, h: i32| {
            if w <= 0 || h <= 0 {
                return;
            }
            let short_landscape = w >= 580 && h <= 460;
            let compact = w < 620 || h < 500;
            if compact {
                s.window.add_css_class("density-compact");
            } else {
                s.window.remove_css_class("density-compact");
            }
            if short_landscape {
                s.main_pane.set_orientation(gtk::Orientation::Horizontal);
                s.controls_top_row.set_orientation(gtk::Orientation::Vertical);
                s.controls_top_row.set_spacing(10);
                s.film_scroll.set_height_request(44);
            } else {
                s.main_pane.set_orientation(gtk::Orientation::Vertical);
                s.controls_top_row.set_orientation(gtk::Orientation::Horizontal);
                s.controls_top_row.set_spacing(16);
                s.film_scroll.set_height_request(if compact { 58 } else { 82 });
            }
        };
        let apply_realize = apply.clone();
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let prev = Cell::new((0_i32, 0_i32));
                let cb = apply_realize.clone();
                surface.connect_layout(move |surf, w, h| {
                    let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                        let g = mon.geometry();
                        (w.min(g.width().max(320)), h.min(g.height().max(300)))
                    });
                    if eff_w > 0 && eff_h > 0 && prev.get() != (eff_w, eff_h) {
                        prev.set((eff_w, eff_h));
                        cb(eff_w, eff_h);
                    }
                });
            }
        });
        let apply_map = apply;
        self.window.connect_map(move |win| {
            let w_ref = win.clone();
            let cb = apply_map.clone();
            glib::idle_add_local_once(move || cb(w_ref.width(), w_ref.height()));
        });
    }

    fn start_preview(&self) {
        self.stop_stream();
        if self.demo_mode.get() {
            self.stream.replace(Some(CameraStream::start_demo()));
            self.stage_stack.set_visible_child_name("live");
            return;
        }
        let cam = self.cameras.borrow().get(self.selected_camera.get()).cloned();
        match cam {
            Some(dev) => match CameraStream::start_v4l2(&dev.path, None, false) {
                Ok(stream) => {
                    self.stream.replace(Some(stream));
                    self.stage_stack.set_visible_child_name("live");
                }
                Err(err) => {
                    self.stage_stack.set_visible_child_name("empty");
                    self.show_toast(&err);
                }
            },
            None => self.stage_stack.set_visible_child_name("empty"),
        }
    }

    fn stop_stream(&self) {
        if let Some(mut s) = self.stream.borrow_mut().take() {
            s.stop_gracefully();
        }
    }

    fn start_frame_pump(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(FRAME_POLL_MS), move || {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            this.pump_frames();
            glib::ControlFlow::Continue
        });
    }

    fn pump_frames(&self) {
        let mut latest: Option<Vec<u8>> = None;
        if let Some(stream) = self.stream.borrow().as_ref() {
            while let Ok(frame) = stream.rx.try_recv() {
                latest = Some(frame);
            }
        }
        if let Some(raw) = latest {
            let processed = process_frame(&raw, FRAME_W, FRAME_H, self.mirror.get(), self.filter.get());
            let bytes = glib::Bytes::from(&processed);
            let tex = gdk::MemoryTexture::new(
                i32::try_from(FRAME_W).unwrap_or(640),
                i32::try_from(FRAME_H).unwrap_or(480),
                gdk::MemoryFormat::R8g8b8,
                &bytes,
                FRAME_W * 3,
            );
            self.viewfinder.set_paintable(Some(&tex));
            self.last_frame.replace(Some(processed));
        }
        if let Some(started) = self.recording_started.get() {
            let secs = started.elapsed().as_secs();
            self.rec_pill.set_label(&format!("● REC {:02}:{:02}", secs / 60, secs % 60));
        }
    }

    fn set_mode(&self, next: CaptureMode) {
        if self.recording_started.get().is_some() {
            return;
        }
        self.mode.set(next);
        match next {
            CaptureMode::Photo => {
                self.photo_mode_btn.add_css_class("active-mode");
                self.video_mode_btn.remove_css_class("active-mode");
                self.shutter_btn.remove_css_class("video-mode");
                self.shutter_btn.set_tooltip_text(Some("Take Selfie Photo (Space)"));
                self.shutter_btn.update_property(&[gtk::accessible::Property::Label("Take Photo")]);
            }
            CaptureMode::Video => {
                self.video_mode_btn.add_css_class("active-mode");
                self.photo_mode_btn.remove_css_class("active-mode");
                self.shutter_btn.add_css_class("video-mode");
                self.shutter_btn.set_tooltip_text(Some("Record Self Video (Space)"));
                self.shutter_btn.update_property(&[gtk::accessible::Property::Label("Record Video")]);
            }
        }
    }

    fn trigger_shutter(self: &Rc<Self>) {
        if self.recording_started.get().is_some() {
            self.stop_video_recording();
            return;
        }
        if self.countdown_source.borrow().is_some() {
            return;
        }
        let delay = self.timer_seconds.get();
        if delay == 0 {
            self.execute_capture();
            return;
        }
        let remaining = Rc::new(Cell::new(delay));
        self.countdown_lbl.set_label(&delay.to_string());
        self.countdown_lbl.set_visible(true);
        let weak = Rc::downgrade(self);
        let rem = Rc::clone(&remaining);
        let id = glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            let next = rem.get().saturating_sub(1);
            rem.set(next);
            if next == 0 {
                this.countdown_lbl.set_visible(false);
                this.countdown_source.borrow_mut().take();
                this.execute_capture();
                glib::ControlFlow::Break
            } else {
                this.countdown_lbl.set_label(&next.to_string());
                glib::ControlFlow::Continue
            }
        });
        self.countdown_source.replace(Some(id));
    }

    fn execute_capture(self: &Rc<Self>) {
        match self.mode.get() {
            CaptureMode::Photo => self.snap_photo(),
            CaptureMode::Video => self.start_video_recording(),
        }
    }

    fn snap_photo(self: &Rc<Self>) {
        let Some(frame) = self.last_frame.borrow().clone() else {
            self.show_toast("Camera is still warming up…");
            return;
        };
        self.trigger_flash();
        let dir = photos_dir(&self.dirs);
        match save_photo(&frame, FRAME_W, FRAME_H, &dir) {
            Ok(path) => {
                let name =
                    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                self.show_toast(&format!("Saved {name}"));
                self.refresh_filmstrip();
            }
            Err(err) => self.show_toast(&err),
        }
    }

    fn start_video_recording(&self) {
        if self.demo_mode.get() {
            self.show_toast("Connect a camera to record self-video");
            return;
        }
        let Some(dev) = self.cameras.borrow().get(self.selected_camera.get()).cloned() else {
            self.show_toast("No camera available for video recording");
            return;
        };
        let dir = videos_dir(&self.dirs);
        let target = unique_capture_path(&dir, "Video", "mp4");
        self.stop_stream();
        match CameraStream::start_v4l2(&dev.path, Some(&target), self.mirror.get()) {
            Ok(stream) => {
                self.stream.replace(Some(stream));
                self.recording_started.set(Some(Instant::now()));
                self.rec_pill.set_label("● REC 00:00");
                self.rec_pill.set_visible(true);
                self.shutter_btn.add_css_class("recording");
                self.shutter_btn.set_label("■");
                self.shutter_btn.update_property(&[gtk::accessible::Property::Label("Stop Recording")]);
            }
            Err(err) => {
                self.show_toast(&err);
                self.start_preview();
            }
        }
    }

    fn stop_video_recording(&self) {
        let saved = self.stream.borrow().as_ref().and_then(|s| s.recording_path.clone());
        self.recording_started.set(None);
        self.rec_pill.set_visible(false);
        self.shutter_btn.remove_css_class("recording");
        self.shutter_btn.set_label("");
        self.shutter_btn.update_property(&[gtk::accessible::Property::Label("Record Video")]);
        self.stop_stream();
        self.start_preview();
        if let Some(path) = saved
            && path.is_file()
        {
            let name =
                path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            self.show_toast(&format!("Saved {name}"));
        }
        self.refresh_filmstrip();
    }

    fn trigger_flash(self: &Rc<Self>) {
        self.flash_box.set_visible(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(FLASH_DURATION, move || {
            if let Some(this) = weak.upgrade() {
                this.flash_box.set_visible(false);
            }
        });
    }

    fn refresh_filmstrip(&self) {
        while let Some(child) = self.filmstrip_box.first_child() {
            self.filmstrip_box.remove(&child);
        }
        let items = list_captures(&photos_dir(&self.dirs), &videos_dir(&self.dirs), FILMSTRIP_LIMIT);
        if items.is_empty() {
            let lbl = gtk::Label::builder()
                .label("Captured selfies and self-videos appear here")
                .wrap(true)
                .justify(gtk::Justification::Center)
                .css_classes(["film-empty"])
                .build();
            self.filmstrip_box.append(&lbl);
            return;
        }
        for item in items {
            let btn = gtk::Button::builder().css_classes(["film-thumb"]).build();
            let name = item.path.file_name().map_or_else(|| "Capture".to_owned(), |n| n.to_string_lossy().into_owned());
            btn.set_tooltip_text(Some(&name));
            btn.update_property(&[gtk::accessible::Property::Label(&format!("Open {name}"))]);
            if item.is_video {
                let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
                row.set_valign(gtk::Align::Center);
                row.append(&gtk::Image::from_icon_name("video-x-generic-symbolic"));
                row.append(&gtk::Label::builder().label("Video").css_classes(["camera-empty-sub"]).build());
                btn.set_child(Some(&row));
            } else if let Ok(tex) = gdk::Texture::from_filename(&item.path) {
                let pic = gtk::Picture::builder()
                    .paintable(&tex)
                    .content_fit(gtk::ContentFit::Cover)
                    .can_shrink(true)
                    .width_request(84)
                    .height_request(58)
                    .build();
                btn.set_valign(gtk::Align::Center);
                btn.set_child(Some(&pic));
            } else {
                btn.set_icon_name("image-x-generic-symbolic");
            }
            let path_str = item.path.to_string_lossy().into_owned();
            let is_video = item.is_video;
            btn.connect_clicked(move |_| {
                let cmd = if is_video { "play" } else { "view" };
                let argv = vec!["neodesk".to_owned(), cmd.to_owned(), path_str.clone()];
                let _ = launching::spawn_here(&argv);
            });
            self.filmstrip_box.append(&btn);
        }
    }

    fn open_captures_folder(&self) {
        let dir = match self.mode.get() {
            CaptureMode::Photo => photos_dir(&self.dirs),
            CaptureMode::Video => videos_dir(&self.dirs),
        };
        let _ = std::fs::create_dir_all(&dir);
        let argv = vec!["neodesk".to_owned(), "explorer".to_owned(), dir.to_string_lossy().into_owned()];
        let _ = launching::spawn_here(&argv);
    }

    fn show_toast(&self, msg: &str) {
        if let Some(prev) = self.toast_timer.borrow_mut().take() {
            prev.remove();
        }
        self.toast_lbl.set_label(msg);
        self.toast_lbl.set_visible(true);
        let lbl = self.toast_lbl.clone();
        let id = glib::timeout_add_local_once(TOAST_HIDE_DELAY, move || {
            lbl.set_visible(false);
        });
        self.toast_timer.replace(Some(id));
    }
}

fn build_ellipsizing_dropdown_factory(max_width_chars: i32, width_chars: i32) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .max_width_chars(max_width_chars)
                .width_chars(width_chars)
                .build();
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (label, option) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>());
        if let (Some(label), Some(option)) = (label, option) {
            label.set_label(&option.string());
        }
    });
    factory
}

fn build_header(
    cameras: &[CameraDevice],
) -> (gtk::HeaderBar, gtk::DropDown, gtk::ToggleButton, gtk::DropDown, gtk::Button) {
    let header = gtk::HeaderBar::new();
    let names: Vec<&str> =
        if cameras.is_empty() { vec!["Camera"] } else { cameras.iter().map(|c| c.label.as_str()).collect() };
    let cam_drop = gtk::DropDown::new(Some(gtk::StringList::new(&names)), gtk::Expression::NONE);
    let cam_factory = build_ellipsizing_dropdown_factory(18, 6);
    let cam_list_factory = build_ellipsizing_dropdown_factory(36, 12);
    cam_drop.set_factory(Some(&cam_factory));
    cam_drop.set_list_factory(Some(&cam_list_factory));
    cam_drop.update_property(&[gtk::accessible::Property::Label("Select camera")]);
    header.set_title_widget(Some(&cam_drop));

    let mirror_btn = gtk::ToggleButton::builder()
        .icon_name("object-flip-horizontal-symbolic")
        .tooltip_text("Mirror Selfie Preview")
        .active(true)
        .build();
    mirror_btn.update_property(&[gtk::accessible::Property::Label("Mirror preview")]);
    header.pack_start(&mirror_btn);

    let timer_labels: Vec<&str> = TIMER_OPTIONS.iter().map(|(l, _)| *l).collect();
    let timer_drop = gtk::DropDown::new(Some(gtk::StringList::new(&timer_labels)), gtk::Expression::NONE);
    timer_drop.update_property(&[gtk::accessible::Property::Label("Countdown timer")]);
    header.pack_end(&timer_drop);

    let folder_btn =
        gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text("Open Camera Captures Folder").build();
    folder_btn.update_property(&[gtk::accessible::Property::Label("Open captures folder")]);
    header.pack_end(&folder_btn);

    (header, cam_drop, mirror_btn, timer_drop, folder_btn)
}

struct StageParts {
    overlay: gtk::Overlay,
    stack: gtk::Stack,
    viewfinder: gtk::Picture,
    countdown_lbl: gtk::Label,
    rec_pill: gtk::Label,
    flash_box: gtk::Box,
    toast_lbl: gtk::Label,
    demo_btn: gtk::Button,
}

fn build_stage() -> StageParts {
    let viewfinder = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Contain)
        .can_shrink(true)
        .hexpand(true)
        .vexpand(true)
        .build();
    let empty_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .margin_start(16)
        .margin_end(16)
        .build();
    empty_box.append(&gtk::Image::builder().icon_name("camera-photo-symbolic").pixel_size(56).build());
    empty_box.append(
        &gtk::Label::builder()
            .label("No Camera Detected")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["camera-empty-title"])
            .build(),
    );
    empty_box.append(
        &gtk::Label::builder()
            .label("Connect a webcam or try the built-in studio preview.")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["camera-empty-sub"])
            .build(),
    );
    let demo_btn = gtk::Button::builder().label("Try Studio Preview").css_classes(["mode-pill", "active-mode"]).build();
    empty_box.append(&demo_btn);

    let stack = gtk::Stack::builder().hexpand(true).vexpand(true).build();
    stack.add_named(&viewfinder, Some("live"));
    stack.add_named(&empty_box, Some("empty"));
    stack.add_css_class("camera-stage");

    let countdown_lbl = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .visible(false)
        .css_classes(["camera-countdown"])
        .build();
    let rec_pill = gtk::Label::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .visible(false)
        .css_classes(["camera-rec-pill"])
        .build();
    let flash_box =
        gtk::Box::builder().hexpand(true).vexpand(true).visible(false).css_classes(["camera-flash"]).build();
    let toast_lbl = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .visible(false)
        .css_classes(["camera-toast"])
        .build();

    let overlay = gtk::Overlay::builder().hexpand(true).vexpand(true).child(&stack).build();
    overlay.add_overlay(&countdown_lbl);
    overlay.add_overlay(&rec_pill);
    overlay.add_overlay(&flash_box);
    overlay.add_overlay(&toast_lbl);

    StageParts { overlay, stack, viewfinder, countdown_lbl, rec_pill, flash_box, toast_lbl, demo_btn }
}

struct ControlParts {
    bar: gtk::Box,
    top_row: gtk::Box,
    filter_scroll: gtk::ScrolledWindow,
    photo_mode_btn: gtk::Button,
    video_mode_btn: gtk::Button,
    shutter_btn: gtk::Button,
    filters: Vec<(PhotoFilter, gtk::Button)>,
}

fn build_controls() -> ControlParts {
    let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
    bar.add_css_class("camera-controls");

    let top_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();

    let photo_mode_btn = gtk::Button::builder()
        .label("Photo")
        .valign(gtk::Align::Center)
        .css_classes(["mode-pill", "active-mode"])
        .build();
    let shutter_btn = gtk::Button::builder()
        .tooltip_text("Take Selfie Photo (Space)")
        .valign(gtk::Align::Center)
        .css_classes(["shutter-btn"])
        .build();
    shutter_btn.update_property(&[gtk::accessible::Property::Label("Take Photo")]);
    let video_mode_btn =
        gtk::Button::builder().label("Video").valign(gtk::Align::Center).css_classes(["mode-pill"]).build();

    top_row.append(&photo_mode_btn);
    top_row.append(&shutter_btn);
    top_row.append(&video_mode_btn);
    bar.append(&top_row);

    let filter_row =
        gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).halign(gtk::Align::Center).build();
    let mut filters = Vec::new();
    for filt in PhotoFilter::ALL {
        let mut cls = vec!["filter-pill"];
        if filt == PhotoFilter::Normal {
            cls.push("active-filter");
        }
        let b = gtk::Button::builder().label(filt.label()).css_classes(cls).build();
        filter_row.append(&b);
        filters.push((filt, b));
    }
    let filter_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .propagate_natural_height(true)
        .margin_start(8)
        .margin_end(8)
        .margin_bottom(4)
        .child(&filter_row)
        .build();

    ControlParts { bar, top_row, filter_scroll, photo_mode_btn, video_mode_btn, shutter_btn, filters }
}

fn build_filmstrip() -> (gtk::ScrolledWindow, gtk::Box) {
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    strip.add_css_class("camera-filmstrip");
    strip.set_valign(gtk::Align::Center);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(false)
        .vexpand(false)
        .height_request(82)
        .child(&strip)
        .build();
    (scroll, strip)
}
