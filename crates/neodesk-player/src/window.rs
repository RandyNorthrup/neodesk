// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass GTK 4 Video & Audio Media Player window (`neodesk-player`).
//!
//! Uses GTK 4's native hardware-accelerated `gtk::Video` / `gtk::MediaFile` pipeline with purely event-driven
//! property signals (zero background polling when paused) and responsive layout sizing across all screen shapes.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};
use neodesk_core::responsive::WidthTier;
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, launching, paths};

use crate::playlist::{self, MediaKind};

const DEFAULT_WIDTH: i32 = 960;
const DEFAULT_HEIGHT: i32 = 620;
const SEEK_STEP_US: i64 = 5_000_000;
const PAGE_VIDEO: &str = "video";
const PAGE_AUDIO: &str = "audio";
const PAGE_EMPTY: &str = "empty";

const PLAYER_MENU_PATH: &str = "/org/neodesk/MediaPlayer/Menu";
const PLAYER_APP_ID: &str = "org.neodesk.MediaPlayer";
const PLAYER_MENU: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "Open Media\u{2026}", shortcut: Some(&["Control", "o"]) },
            MenuEntry::Action { id: 102, label: "Show in File Explorer", shortcut: None },
            MenuEntry::Separator { id: 103 },
            MenuEntry::Action { id: 104, label: "Close", shortcut: Some(&["Escape"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Playback",
        items: &[
            MenuEntry::Action { id: 201, label: "Play / Pause", shortcut: Some(&["space"]) },
            MenuEntry::Action { id: 202, label: "Previous Track", shortcut: None },
            MenuEntry::Action { id: 203, label: "Next Track", shortcut: None },
            MenuEntry::Separator { id: 204 },
            MenuEntry::Action { id: 205, label: "Seek Backward 5s", shortcut: Some(&["Left"]) },
            MenuEntry::Action { id: 206, label: "Seek Forward 5s", shortcut: Some(&["Right"]) },
            MenuEntry::Action { id: 207, label: "Toggle Loop", shortcut: Some(&["l"]) },
            MenuEntry::Action { id: 208, label: "Toggle Mute", shortcut: Some(&["m"]) },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[MenuEntry::Action { id: 301, label: "Full Screen", shortcut: Some(&["F11"]) }],
    },
];

const CSS: &str = r#"
window.neodesk-player { background: #0d0809; color: #f0d4cf; }
window.neodesk-player headerbar {
  background: linear-gradient(170deg, #2b1a1e 0%, #160d10 100%);
  color: #f0d4cf;
  border-bottom: 1px solid rgba(183, 110, 121, 0.30);
  box-shadow: none;
  min-height: 46px;
}
.player-title { font-weight: 700; color: #f4ded9; }
.player-subtitle { font-size: 9pt; color: rgba(224, 191, 184, 0.68); font-feature-settings: "tnum"; }
window.neodesk-player headerbar button,
window.neodesk-player headerbar togglebutton {
  background: transparent;
  color: #e0bfb8;
  border: 1px solid transparent;
  border-radius: 8px;
  box-shadow: none;
  min-width: 30px;
  min-height: 30px;
}
window.neodesk-player headerbar button:hover,
window.neodesk-player headerbar togglebutton:hover {
  background: rgba(224, 191, 184, 0.12);
  border-color: rgba(224, 191, 184, 0.20);
}
window.neodesk-player headerbar togglebutton:checked {
  background: rgba(183, 110, 121, 0.42);
  border-color: #d4949f;
}
.player-stage { background: #090506; }
.player-audio-card {
  background: linear-gradient(155deg, rgba(44, 24, 30, 0.90), rgba(18, 10, 13, 0.94));
  border: 1px solid rgba(183, 110, 121, 0.36);
  border-radius: 22px;
  padding: 28px 34px;
}
.player-audio-icon { color: #d4949f; }
.player-audio-title { font-size: 16pt; font-weight: 700; color: #f8ebe8; }
.player-audio-meta { font-size: 10pt; color: rgba(224, 191, 184, 0.72); }
.player-deck-arc {
  background: linear-gradient(175deg, rgba(36, 20, 25, 0.90), rgba(16, 9, 12, 0.94));
  border: 1px solid rgba(183, 110, 121, 0.36);
  border-radius: 34px 34px 22px 22px;
  padding: 10px 22px 12px 22px;
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.55);
}
scale.player-scrub trough {
  min-height: 5px;
  border-radius: 999px;
  background: rgba(224, 191, 184, 0.16);
}
scale.player-scrub highlight {
  border-radius: 999px;
  background: #b76e79;
}
scale.player-scrub slider {
  min-width: 14px;
  min-height: 14px;
  margin: 0;
  border-radius: 999px;
  background: #f8ebe8;
  border: 2px solid #b76e79;
}
button.player-transport {
  background: rgba(255, 255, 255, 0.06);
  color: #f4ded9;
  border: 1px solid rgba(224, 191, 184, 0.18);
  border-radius: 999px;
  min-width: 36px;
  min-height: 36px;
  padding: 0 10px;
  box-shadow: none;
}
button.player-transport:hover { background: rgba(224, 191, 184, 0.16); }
button.player-transport.arc-outer { margin-top: 12px; }
button.player-transport.arc-mid { margin-top: 5px; }
button.player-transport.primary-play {
  background: #b76e79;
  color: #1a0f12;
  border-color: #b76e79;
  min-width: 46px;
  min-height: 46px;
  margin-bottom: 8px;
}
button.player-transport.primary-play:hover { background: #c98591; }
button.player-transport:disabled { opacity: 0.35; }
.player-time { font-size: 9pt; color: rgba(224, 191, 184, 0.78); font-feature-settings: "tnum"; }
"#;

/// Install the recoloured NeoDesk Media Player stylesheet on `display`.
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

/// One NeoDesk Media Player window.
pub struct PlayerWindow {
    window: gtk::ApplicationWindow,
    title: gtk::Label,
    subtitle: gtk::Label,
    stack: gtk::Stack,
    video: gtk::Video,
    audio_title: gtk::Label,
    audio_meta: gtk::Label,
    play_btn: gtk::Button,
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
    mute_btn: gtk::ToggleButton,
    loop_btn: gtk::ToggleButton,
    time_label: gtk::Label,
    scrubber: gtk::Scale,
    updating_scrub: Cell<bool>,
    playlist: RefCell<Vec<PathBuf>>,
    index: Cell<usize>,
    media: RefCell<Option<gtk::MediaFile>>,
    demo_mode: Cell<bool>,
    demo_playing: Cell<bool>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

impl PlayerWindow {
    /// Open the Media Player window (optionally on `initial_path` or in `--demo` preview mode).
    #[must_use]
    pub fn open(app: &gtk::Application, initial_path: Option<&Path>, demo: bool) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Media Player")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class("neodesk-player");

        let header = gtk::HeaderBar::new();
        let title = gtk::Label::builder()
            .label("Media Player")
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(38)
            .css_classes(["player-title"])
            .build();
        let subtitle = gtk::Label::builder().css_classes(["player-subtitle"]).build();
        let title_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).build();
        title_box.append(&title);
        title_box.append(&subtitle);
        header.set_title_widget(Some(&title_box));

        let open_btn =
            gtk::Button::builder().icon_name("document-open-symbolic").tooltip_text("Open Media File (Ctrl+O)").build();
        open_btn.update_property(&[gtk::accessible::Property::Label("Open Media File")]);
        header.pack_start(&open_btn);

        let reveal_btn =
            gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text("Show in File Explorer").build();
        reveal_btn.update_property(&[gtk::accessible::Property::Label("Show in File Explorer")]);

        let loop_btn =
            gtk::ToggleButton::builder().icon_name("media-playlist-repeat-symbolic").tooltip_text("Loop (L)").build();
        loop_btn.update_property(&[gtk::accessible::Property::Label("Loop Playback")]);

        let fullscreen_btn =
            gtk::Button::builder().icon_name("view-fullscreen-symbolic").tooltip_text("Full Screen (F11)").build();
        fullscreen_btn.update_property(&[gtk::accessible::Property::Label("Full Screen")]);

        header.pack_end(&fullscreen_btn);
        header.pack_end(&loop_btn);
        header.pack_end(&reveal_btn);
        window.set_titlebar(Some(&header));

        let stack = gtk::Stack::builder().hexpand(true).vexpand(true).css_classes(["player-stage"]).build();

        let video = gtk::Video::builder().hexpand(true).vexpand(true).autoplay(true).build();
        stack.add_named(&video, Some(PAGE_VIDEO));

        let (audio_page, audio_title, audio_meta) = build_audio_card();
        stack.add_named(&audio_page, Some(PAGE_AUDIO));

        let empty_page = build_empty_state(&open_btn);
        stack.add_named(&empty_page, Some(PAGE_EMPTY));

        let (deck, prev_btn, play_btn, next_btn, seek_back, seek_fwd, mute_btn, time_label, scrubber) = build_deck();

        // Float the arc-shaped frosted-glass transport capsule gracefully above the bottom dock crest
        // so playback controls mirror NeoDesk's Arc Burst dock and are never obscured by it.
        let overlay = gtk::Overlay::builder().child(&stack).hexpand(true).vexpand(true).build();
        overlay.add_overlay(&deck);
        window.set_child(Some(&overlay));

        let this = Rc::new(Self {
            window,
            title,
            subtitle,
            stack,
            video,
            audio_title,
            audio_meta,
            play_btn,
            prev_btn,
            next_btn,
            mute_btn,
            loop_btn,
            time_label,
            scrubber,
            updating_scrub: Cell::new(false),
            playlist: RefCell::new(Vec::new()),
            index: Cell::new(0),
            media: RefCell::new(None),
            demo_mode: Cell::new(demo),
            demo_playing: Cell::new(false),
            menu_reg: RefCell::default(),
        });

        this.wire_controls(&open_btn, &reveal_btn, &fullscreen_btn, &seek_back, &seek_fwd);
        this.wire_app_menu();
        this.wire_responsive(&deck, &audio_page);

        if let Some(path) = initial_path {
            this.load_file(path);
        } else if demo {
            this.load_demo();
        } else {
            this.stack.set_visible_child_name(PAGE_EMPTY);
            this.sync_buttons();
        }

        this.window.present();
        this
    }

    fn wire_controls(
        self: &Rc<Self>,
        open_btn: &gtk::Button,
        reveal_btn: &gtk::Button,
        fullscreen_btn: &gtk::Button,
        seek_back: &gtk::Button,
        seek_fwd: &gtk::Button,
    ) {
        let w = Rc::downgrade(self);
        self.play_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.toggle_play();
            }
        });
        let w = Rc::downgrade(self);
        self.prev_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.step(-1);
            }
        });
        let w = Rc::downgrade(self);
        self.next_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.step(1);
            }
        });
        let w = Rc::downgrade(self);
        seek_back.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.seek_by(-SEEK_STEP_US);
            }
        });
        let w = Rc::downgrade(self);
        seek_fwd.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.seek_by(SEEK_STEP_US);
            }
        });
        let w = Rc::downgrade(self);
        self.mute_btn.connect_toggled(move |btn| {
            if let Some(this) = w.upgrade()
                && let Some(mf) = this.media.borrow().as_ref()
            {
                mf.set_muted(btn.is_active());
            }
        });
        let w = Rc::downgrade(self);
        self.loop_btn.connect_toggled(move |btn| {
            if let Some(this) = w.upgrade()
                && let Some(mf) = this.media.borrow().as_ref()
            {
                mf.set_loop(btn.is_active());
            }
        });
        let w = Rc::downgrade(self);
        open_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.choose_file();
            }
        });
        let w = Rc::downgrade(self);
        reveal_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.reveal_current();
            }
        });
        let w = Rc::downgrade(self);
        fullscreen_btn.connect_clicked(move |_| {
            if let Some(this) = w.upgrade() {
                this.toggle_fullscreen();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(this) = w.upgrade() else { return glib::Propagation::Proceed };
            if this.on_key(key, mods) { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.window.add_controller(keys);

        let w = Rc::downgrade(self);
        self.scrubber.connect_value_changed(move |sc| {
            let Some(this) = w.upgrade() else { return };
            if this.updating_scrub.get() {
                return;
            }
            if let Some(mf) = this.media.borrow().as_ref() {
                let dur = mf.duration();
                if dur > 0 {
                    #[expect(
                        clippy::cast_precision_loss,
                        clippy::cast_possible_truncation,
                        reason = "seek position fraction"
                    )]
                    let target = ((dur as f64) * sc.value().clamp(0.0, 1.0)) as i64;
                    mf.seek(target);
                }
            }
        });

        let keep = Rc::clone(self);
        self.window.connect_close_request(move |_| {
            keep.stop_current();
            keep.menu_reg.borrow_mut().take();
            glib::Propagation::Proceed
        });
    }

    fn wire_app_menu(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let reg = AppMenuRegistration::register(
            PLAYER_APP_ID,
            PLAYER_MENU_PATH,
            PLAYER_MENU,
            Rc::new(move |id| {
                let Some(this) = weak.upgrade() else { return };
                match id {
                    101 => this.choose_file(),
                    102 => this.reveal_current(),
                    104 => this.window.close(),
                    201 => this.toggle_play(),
                    202 => this.step(-1),
                    203 => this.step(1),
                    205 => this.seek_by(-SEEK_STEP_US),
                    206 => this.seek_by(SEEK_STEP_US),
                    207 => this.loop_btn.set_active(!this.loop_btn.is_active()),
                    208 => this.mute_btn.set_active(!this.mute_btn.is_active()),
                    301 => this.toggle_fullscreen(),
                    _ => {}
                }
            }),
        );
        self.menu_reg.replace(reg);
    }

    fn wire_responsive(&self, deck: &gtk::Box, audio_page: &gtk::Box) {
        let deck_ref = deck.clone();
        let audio_ref = audio_page.clone();
        let prev = Cell::new((0_i32, 0_i32));
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let d = deck_ref.clone();
                let a = audio_ref.clone();
                let p = prev.clone();
                surface.connect_layout(move |_, w, h| {
                    if w > 0 && h > 0 && p.get() != (w, h) {
                        p.set((w, h));
                        let compact = matches!(WidthTier::for_width(w), WidthTier::Compact) || h < 480;
                        d.set_margin_bottom(if compact { 16 } else { 72 });
                        let pad = if compact { 12 } else { 32 };
                        a.set_margin_start(pad);
                        a.set_margin_end(pad);
                    }
                });
            }
        });
    }

    fn on_key(self: &Rc<Self>, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        match key {
            gdk::Key::space => {
                self.toggle_play();
                true
            }
            gdk::Key::Left => {
                self.seek_by(-SEEK_STEP_US);
                true
            }
            gdk::Key::Right => {
                self.seek_by(SEEK_STEP_US);
                true
            }
            gdk::Key::m | gdk::Key::M => {
                self.mute_btn.set_active(!self.mute_btn.is_active());
                true
            }
            gdk::Key::l | gdk::Key::L => {
                self.loop_btn.set_active(!self.loop_btn.is_active());
                true
            }
            gdk::Key::F11 => {
                self.toggle_fullscreen();
                true
            }
            gdk::Key::o | gdk::Key::O if ctrl => {
                self.choose_file();
                true
            }
            gdk::Key::Escape => {
                if self.window.is_fullscreen() {
                    self.window.unfullscreen();
                } else {
                    self.window.close();
                }
                true
            }
            _ => false,
        }
    }

    fn load_demo(self: &Rc<Self>) {
        self.demo_mode.set(true);
        self.demo_playing.set(false);
        self.title.set_text("NeoDesk Studio Preview");
        self.subtitle.set_text("Demo  \u{00b7}  Ready");
        self.audio_title.set_text("NeoDesk Media Player");
        self.audio_meta.set_text("Video & Audio  \u{00b7}  Hardware-Accelerated GTK 4 Playback");
        self.time_label.set_text("0:00 / 0:30");
        self.stack.set_visible_child_name(PAGE_AUDIO);
        self.sync_buttons();
    }

    fn load_file(self: &Rc<Self>, path: &Path) {
        self.demo_mode.set(false);
        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let list = playlist::sibling_playlist(&abs);
        let idx = list.iter().position(|p| p == &abs).unwrap_or(0);
        self.playlist.replace(list);
        self.index.set(idx);
        self.open_index(idx);
    }

    fn stop_current(&self) {
        if let Some(old) = self.media.borrow_mut().take() {
            old.pause();
            old.clear();
        }
        self.video.set_media_stream(None::<&gtk::MediaStream>);
    }

    fn open_index(self: &Rc<Self>, idx: usize) {
        self.stop_current();
        let (path, total) = {
            let list = self.playlist.borrow();
            let Some(p) = list.get(idx).cloned() else { return };
            (p, list.len())
        };
        self.index.set(idx);
        let name = path.file_name().map_or_else(|| "Media".to_owned(), |n| n.to_string_lossy().into_owned());
        self.title.set_text(&name);
        self.window.set_title(Some(&name));

        let kind = playlist::classify(&path).unwrap_or(MediaKind::Video);
        let kind_label = if kind == MediaKind::Audio { "Audio" } else { "Video" };
        self.subtitle.set_text(&format!("{} of {total}  \u{00b7}  {kind_label}", idx + 1));

        let file = gio::File::for_path(&path);
        let mf = gtk::MediaFile::for_file(&file);
        mf.set_loop(self.loop_btn.is_active());
        mf.set_muted(self.mute_btn.is_active());

        let w = Rc::downgrade(self);
        mf.connect_playing_notify(move |_| {
            if let Some(this) = w.upgrade() {
                this.sync_buttons();
            }
        });
        let w = Rc::downgrade(self);
        mf.connect_timestamp_notify(move |stream| {
            if let Some(this) = w.upgrade() {
                this.update_time(stream.timestamp(), stream.duration());
            }
        });
        let w = Rc::downgrade(self);
        mf.connect_duration_notify(move |stream| {
            if let Some(this) = w.upgrade() {
                this.update_time(stream.timestamp(), stream.duration());
            }
        });

        self.video.set_media_stream(Some(&mf));
        if kind == MediaKind::Audio {
            self.audio_title.set_text(&name);
            self.audio_meta.set_text(&format!("Track {} of {total}  \u{00b7}  {kind_label}", idx + 1));
            self.stack.set_visible_child_name(PAGE_AUDIO);
        } else {
            self.stack.set_visible_child_name(PAGE_VIDEO);
        }

        mf.play();
        self.media.replace(Some(mf));
        self.sync_buttons();
        neodesk_core::memory::settle();
    }

    fn update_time(&self, pos_us: i64, dur_us: i64) {
        let pos = playlist::format_time_us(pos_us);
        let dur = playlist::format_time_us(dur_us);
        self.time_label.set_text(&format!("{pos} / {dur}"));
        if dur_us > 0 {
            #[expect(clippy::cast_precision_loss, reason = "scrubber ratio")]
            let frac = (pos_us as f64 / dur_us as f64).clamp(0.0, 1.0);
            self.updating_scrub.set(true);
            self.scrubber.set_value(frac);
            self.updating_scrub.set(false);
        }
    }

    fn toggle_play(&self) {
        if self.demo_mode.get() {
            let next = !self.demo_playing.get();
            self.demo_playing.set(next);
            self.subtitle.set_text(if next { "Demo  \u{00b7}  Playing" } else { "Demo  \u{00b7}  Paused" });
            self.sync_buttons();
            return;
        }
        if let Some(mf) = self.media.borrow().as_ref() {
            if mf.is_playing() {
                mf.pause();
            } else {
                mf.play();
            }
        }
        self.sync_buttons();
    }

    fn seek_by(&self, delta_us: i64) {
        if let Some(mf) = self.media.borrow().as_ref() {
            let dur = mf.duration();
            let target = (mf.timestamp() + delta_us).max(0);
            let clamped = if dur > 0 { target.min(dur) } else { target };
            mf.seek(clamped);
        }
    }

    fn step(self: &Rc<Self>, delta: isize) {
        let count = self.playlist.borrow().len();
        if count == 0 {
            return;
        }
        let next = self.index.get().saturating_add_signed(delta).min(count - 1);
        if next != self.index.get() {
            self.open_index(next);
        }
    }

    fn choose_file(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Open Media File").modal(true).build();
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Video & Audio"));
        filter.add_mime_type("video/*");
        filter.add_mime_type("audio/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));

        let weak = Rc::downgrade(self);
        dialog.open(Some(&self.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
                && let Some(this) = weak.upgrade()
            {
                this.load_file(&path);
            }
        });
    }

    fn reveal_current(&self) {
        let list = self.playlist.borrow();
        let Some(path) = list.get(self.index.get()) else { return };
        let parent = path.parent().unwrap_or(path);
        let _ = launching::spawn_here(&[
            "neodesk".to_owned(),
            "explorer".to_owned(),
            parent.to_string_lossy().into_owned(),
        ]);
    }

    fn toggle_fullscreen(&self) {
        if self.window.is_fullscreen() {
            self.window.unfullscreen();
        } else {
            self.window.fullscreen();
        }
    }

    fn sync_buttons(&self) {
        let playing = if self.demo_mode.get() {
            self.demo_playing.get()
        } else {
            self.media.borrow().as_ref().is_some_and(MediaStreamExt::is_playing)
        };
        let has_media = self.demo_mode.get() || !self.playlist.borrow().is_empty();
        self.play_btn.set_sensitive(has_media);
        self.play_btn.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.play_btn.set_tooltip_text(Some(if playing { "Pause (Space)" } else { "Play (Space)" }));
        self.play_btn.update_property(&[gtk::accessible::Property::Label(if playing { "Pause" } else { "Play" })]);

        let count = self.playlist.borrow().len();
        let idx = self.index.get();
        self.prev_btn.set_sensitive(idx > 0);
        self.next_btn.set_sensitive(count > 0 && idx + 1 < count);
    }
}

fn build_audio_card() -> (gtk::Box, gtk::Label, gtk::Label) {
    let wrap = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .margin_start(32)
        .margin_end(32)
        .build();
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .css_classes(["player-audio-card"])
        .build();
    let icon = gtk::Image::builder()
        .icon_name("audio-x-generic-symbolic")
        .pixel_size(72)
        .css_classes(["player-audio-icon"])
        .build();
    let title = gtk::Label::builder()
        .label("Now Playing")
        .ellipsize(pango::EllipsizeMode::End)
        .max_width_chars(34)
        .css_classes(["player-audio-title"])
        .build();
    let meta = gtk::Label::builder().css_classes(["player-audio-meta"]).build();
    card.append(&icon);
    card.append(&title);
    card.append(&meta);
    wrap.append(&card);
    (wrap, title, meta)
}

fn build_empty_state(header_open_btn: &gtk::Button) -> gtk::Box {
    let box_ = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let icon = gtk::Image::builder().icon_name("video-x-generic-symbolic").pixel_size(64).build();
    let title = gtk::Label::builder().label("Open a Video or Audio File").css_classes(["player-audio-title"]).build();
    let sub = gtk::Label::builder()
        .label("Supports MP4, MKV, WebM, MOV, MP3, FLAC, OGG, and WAV")
        .css_classes(["player-audio-meta"])
        .build();
    let btn =
        gtk::Button::builder().label("Choose File\u{2026}").css_classes(["player-transport", "primary-play"]).build();
    let open_clone = header_open_btn.clone();
    btn.connect_clicked(move |_| open_clone.emit_clicked());
    box_.append(&icon);
    box_.append(&title);
    box_.append(&sub);
    box_.append(&btn);
    box_
}

#[allow(clippy::type_complexity)] // fixed tuple of arc-curved transport deck controls
fn build_deck() -> (
    gtk::Box,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::Button,
    gtk::ToggleButton,
    gtk::Label,
    gtk::Scale,
) {
    let deck = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(72)
        .width_request(440)
        .css_classes(["player-deck-arc"])
        .build();

    let scrub_row = gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).build();
    let time = gtk::Label::builder().label("0:00 / 0:00").css_classes(["player-time"]).build();
    let scrubber = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.005);
    scrubber.set_draw_value(false);
    scrubber.set_hexpand(true);
    scrubber.add_css_class("player-scrub");
    scrubber.update_property(&[gtk::accessible::Property::Label("Playback Position")]);
    scrub_row.append(&scrubber);
    scrub_row.append(&time);

    let controls = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let prev = gtk::Button::builder()
        .icon_name("media-skip-backward-symbolic")
        .tooltip_text("Previous")
        .valign(gtk::Align::Center)
        .css_classes(["player-transport", "arc-outer"])
        .build();
    prev.update_property(&[gtk::accessible::Property::Label("Previous Track")]);

    let seek_back = gtk::Button::builder()
        .icon_name("media-seek-backward-symbolic")
        .tooltip_text("Seek Back 5s")
        .valign(gtk::Align::Center)
        .css_classes(["player-transport", "arc-mid"])
        .build();
    seek_back.update_property(&[gtk::accessible::Property::Label("Seek Backward")]);

    let play = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic")
        .tooltip_text("Play (Space)")
        .valign(gtk::Align::Center)
        .css_classes(["player-transport", "primary-play"])
        .build();
    play.update_property(&[gtk::accessible::Property::Label("Play")]);

    let seek_fwd = gtk::Button::builder()
        .icon_name("media-seek-forward-symbolic")
        .tooltip_text("Seek Forward 5s")
        .valign(gtk::Align::Center)
        .css_classes(["player-transport", "arc-mid"])
        .build();
    seek_fwd.update_property(&[gtk::accessible::Property::Label("Seek Forward")]);

    let next = gtk::Button::builder()
        .icon_name("media-skip-forward-symbolic")
        .tooltip_text("Next")
        .valign(gtk::Align::Center)
        .css_classes(["player-transport", "arc-outer"])
        .build();
    next.update_property(&[gtk::accessible::Property::Label("Next Track")]);

    let mute = gtk::ToggleButton::builder()
        .icon_name("audio-volume-high-symbolic")
        .tooltip_text("Mute (M)")
        .valign(gtk::Align::Center)
        .css_classes(["player-transport", "arc-outer"])
        .build();
    mute.update_property(&[gtk::accessible::Property::Label("Mute")]);

    controls.append(&prev);
    controls.append(&seek_back);
    controls.append(&play);
    controls.append(&seek_fwd);
    controls.append(&next);
    controls.append(&mute);

    deck.append(&scrub_row);
    deck.append(&controls);
    (deck, prev, play, next, seek_back, seek_fwd, mute, time, scrubber)
}
