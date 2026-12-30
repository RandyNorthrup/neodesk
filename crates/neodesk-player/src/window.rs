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
use neodesk_core::responsive::{self, Density, Orientation, WidthTier};
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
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
.player-title { font-size: 11px; font-weight: 700; color: #f4ded9; }
.player-subtitle { font-size: 9.5px; color: rgba(224, 191, 184, 0.68); font-feature-settings: "tnum"; }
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
.player-deck-wrap {
  background: transparent;
}
.player-deck {
  background: transparent;
  padding: 0 18px 10px 18px;
}
button.player-transport,
togglebutton.player-transport {
  background: rgba(255, 255, 255, 0.06);
  color: #f4ded9;
  border: 1px solid rgba(224, 191, 184, 0.16);
  border-radius: 999px;
  min-width: 34px;
  min-height: 34px;
  padding: 0 10px;
  box-shadow: none;
}
button.player-transport:hover,
togglebutton.player-transport:hover { background: rgba(224, 191, 184, 0.16); }
togglebutton.player-transport:checked {
  background: rgba(183, 110, 121, 0.42);
  border-color: #d4949f;
  color: #f4ded9;
}
button.player-transport.arch-shoulder { margin-bottom: 12px; }
button.player-transport.arch-mid { margin-bottom: 34px; }
button.player-transport.primary-play {
  background: #b76e79;
  color: #1a0f12;
  border-color: #b76e79;
  min-width: 42px;
  min-height: 42px;
}
.player-deck button.player-transport.primary-play {
  margin-bottom: 46px;
}
button.player-transport.primary-play:hover { background: #c98591; color: #1a0f12; }
button.player-transport:disabled { opacity: 0.35; }
.player-time { font-size: 9.5pt; color: rgba(224, 191, 184, 0.78); font-feature-settings: "tnum"; margin-bottom: 6px; }
.player-mute-wing { margin-bottom: 2px; }
window.neodesk-player.tier-compact .player-audio-card { padding: 16px 14px; }
window.neodesk-player.tier-compact .player-deck { padding: 0 6px 6px 6px; }
window.neodesk-player.tier-compact .player-time { font-size: 8.5pt; }
window.neodesk-player.tier-compact button.player-transport,
window.neodesk-player.tier-compact togglebutton.player-transport {
  min-width: 28px;
  min-height: 28px;
  padding: 0 4px;
}
window.neodesk-player.tier-compact button.player-transport.primary-play {
  min-width: 34px;
  min-height: 34px;
  padding: 0 4px;
}
"#;

/// Install the unified NeoDesk app chrome and recoloured Media Player stylesheet on `display`.
pub fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
    let theme = theme_model::builtin(&theme_name)
        .or_else(|_| theme_model::builtin(&config::Config::default().appearance.theme))
        .ok();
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
    let styled = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&styled);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

/// One NeoDesk Media Player window.
pub struct PlayerWindow {
    window: gtk::ApplicationWindow,
    title: gtk::Label,
    subtitle: gtk::Label,
    stack: gtk::Stack,
    deck_wrap: gtk::Overlay,
    video: gtk::Video,
    audio_title: gtk::Label,
    audio_meta: gtk::Label,
    play_btn: gtk::Button,
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
    mute_btn: gtk::ToggleButton,
    loop_btn: gtk::ToggleButton,
    time_label: gtk::Label,
    playlist: RefCell<Vec<PathBuf>>,
    /// The files of the playlist were opened together: when one ends, the next one plays.
    plays_on: Cell<bool>,
    index: Cell<usize>,
    media: RefCell<Option<gtk::MediaFile>>,
    demo_mode: Cell<bool>,
    demo_playing: Cell<bool>,
    menu_reg: RefCell<Option<AppMenuRegistration>>,
}

impl PlayerWindow {
    /// Open the Media Player window: with one file and the others of its folder to go to, with several files that play one
    /// after the other, or empty. `demo` is the `--demo` preview mode.
    #[must_use]
    pub fn open(app: &gtk::Application, files: &[PathBuf], demo: bool) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Media Player")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .build();
        window.add_css_class(APP_CHROME_CLASS);
        window.add_css_class("neodesk-player");

        let header = gtk::HeaderBar::new();
        let title = gtk::Label::builder()
            .label("Media Player")
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .max_width_chars(38)
            .css_classes(["player-title"])
            .build();
        let subtitle = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::End)
            .width_chars(1)
            .max_width_chars(34)
            .visible(false)
            .css_classes(["player-subtitle"])
            .build();
        let title_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).build();
        title_box.append(&title);
        title_box.append(&subtitle);
        header.set_title_widget(Some(&title_box));

        let open_btn =
            gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("Open Media File (Ctrl+O)").build();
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

        let deck = build_deck();

        let overlay = gtk::Overlay::builder().child(&stack).hexpand(true).vexpand(true).build();
        overlay.add_overlay(&deck.wrap);
        window.set_child(Some(&overlay));

        let this = Rc::new(Self {
            window,
            title,
            subtitle,
            stack,
            deck_wrap: deck.wrap,
            video,
            audio_title,
            audio_meta,
            play_btn: deck.play,
            prev_btn: deck.prev,
            next_btn: deck.next,
            mute_btn: deck.mute,
            loop_btn,
            time_label: deck.time,
            playlist: RefCell::new(Vec::new()),
            plays_on: Cell::new(false),
            index: Cell::new(0),
            media: RefCell::new(None),
            demo_mode: Cell::new(demo),
            demo_playing: Cell::new(false),
            menu_reg: RefCell::default(),
        });

        this.wire_controls(&open_btn, &reveal_btn, &fullscreen_btn, &deck.seek_back, &deck.seek_fwd);
        this.wire_app_menu();
        this.wire_responsive(&deck.bar, &deck.controls, &audio_page);

        match files {
            [] if demo => this.load_demo(),
            [] => {
                this.stack.set_visible_child_name(PAGE_EMPTY);
                this.sync_buttons();
            }
            [file] => this.load_file(file),
            files => this.load_files(files),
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

    fn wire_responsive(&self, deck_bar: &gtk::Box, controls: &gtk::Box, audio_page: &gtk::Box) {
        let win_weak = self.window.downgrade();
        let bar_ref = deck_bar.clone();
        let ctrl_ref = controls.clone();
        let audio_ref = audio_page.clone();
        let prev = Rc::new(Cell::new((0_i32, 0_i32)));
        let prev_apply = Rc::clone(&prev);
        let apply = Rc::new(move |w: i32, h: i32| {
            if w <= 0 || h <= 0 || prev_apply.get() == (w, h) {
                return;
            }
            let Some(win_ref) = win_weak.upgrade() else { return };
            prev_apply.set((w, h));
            let tier = WidthTier::for_width(w);
            for cls in responsive::ALL_LAYOUT_CLASSES {
                win_ref.remove_css_class(cls);
            }
            win_ref.add_css_class(tier.css_class());
            win_ref.add_css_class(Density::for_size(w, h).css_class());
            win_ref.add_css_class(Orientation::for_size(w, h).css_class());

            let compact = matches!(tier, WidthTier::Compact) || h < 480;
            let pad = if compact { 12 } else { 32 };
            audio_ref.set_margin_start(pad);
            audio_ref.set_margin_end(pad);
            bar_ref.set_spacing(if compact { 4 } else { 12 });
            ctrl_ref.set_spacing(if compact { 4 } else { 14 });
        });
        let apply_realize = Rc::clone(&apply);
        self.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let cb = Rc::clone(&apply_realize);
                surface.connect_layout(move |surf, w, h| {
                    let (eff_w, eff_h) = surf.display().monitor_at_surface(surf).map_or((w, h), |mon| {
                        let g = mon.geometry();
                        (w.min(g.width().max(320)), h.min(g.height().max(300)))
                    });
                    if eff_w > 0 && eff_h > 0 {
                        cb(eff_w, eff_h);
                    }
                });
            }
        });
        let apply_map = apply;
        self.window.connect_map(move |win| {
            let w_weak = win.downgrade();
            let cb = Rc::clone(&apply_map);
            glib::idle_add_local_once(move || {
                if let Some(w_ref) = w_weak.upgrade() {
                    cb(w_ref.width(), w_ref.height());
                }
            });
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
        self.subtitle.set_visible(true);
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
        self.plays_on.set(false);
        self.index.set(idx);
        self.open_index(idx);
    }

    fn load_files(self: &Rc<Self>, files: &[PathBuf]) {
        self.demo_mode.set(false);
        self.playlist.replace(files.to_vec());
        self.plays_on.set(true);
        self.open_index(0);
    }

    /// Go on to the next file when `stream` is over, or can't be played.
    fn play_on(self: &Rc<Self>, stream: &gtk::MediaFile) {
        if !self.plays_on.get() || !(stream.is_ended() || stream.error().is_some()) {
            return;
        }
        // not from within a message of the stream that has to go
        let (this, stream) = (Rc::downgrade(self), stream.clone());
        glib::idle_add_local_once(move || {
            if let Some(this) = this.upgrade()
                && this.media.borrow().as_ref() == Some(&stream)
            {
                this.step(1);
            }
        });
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
        self.subtitle.set_visible(true);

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
        let w = Rc::downgrade(self);
        mf.connect_ended_notify(move |stream| {
            if let Some(this) = w.upgrade() {
                this.play_on(stream);
            }
        });
        let w = Rc::downgrade(self);
        mf.connect_error_notify(move |stream| {
            if let Some(this) = w.upgrade() {
                this.play_on(stream);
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
    }

    fn toggle_play(&self) {
        if self.demo_mode.get() {
            let next = !self.demo_playing.get();
            self.demo_playing.set(next);
            self.subtitle.set_text(if next { "Demo  \u{00b7}  Playing" } else { "Demo  \u{00b7}  Paused" });
            self.subtitle.set_visible(true);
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
        self.deck_wrap.set_visible(has_media);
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
        .width_chars(1)
        .max_width_chars(34)
        .css_classes(["player-audio-title"])
        .build();
    let meta =
        gtk::Label::builder().wrap(true).justify(gtk::Justification::Center).css_classes(["player-audio-meta"]).build();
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
        .margin_start(16)
        .margin_end(16)
        .build();
    let icon = gtk::Image::builder().icon_name("video-x-generic-symbolic").pixel_size(64).build();
    let title = gtk::Label::builder()
        .label("Open a Video or Audio File")
        .wrap(true)
        .justify(gtk::Justification::Center)
        .css_classes(["player-audio-title"])
        .build();
    let sub = gtk::Label::builder()
        .label("Supports MP4, MKV, WebM, MOV, MP3, FLAC, OGG, and WAV")
        .wrap(true)
        .justify(gtk::Justification::Center)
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

struct DeckPalette {
    top: (f64, f64, f64),
    bottom: (f64, f64, f64),
    border: (f64, f64, f64),
}

fn rgb_unit(rgb: theme_model::Rgb) -> (f64, f64, f64) {
    (f64::from(rgb.r) / 255.0, f64::from(rgb.g) / 255.0, f64::from(rgb.b) / 255.0)
}

fn active_deck_palette() -> DeckPalette {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |cfg| cfg.appearance.theme);
    if let Ok(theme) = theme_model::builtin(&theme_name) {
        return DeckPalette { top: rgb_unit(theme.base), bottom: rgb_unit(theme.bg), border: rgb_unit(theme.accent) };
    }
    DeckPalette { top: (0.12, 0.07, 0.09), bottom: (0.06, 0.03, 0.04), border: (0.72, 0.43, 0.47) }
}

fn draw_arched_deck_bg(cr: &gtk::cairo::Context, width: i32, height: i32) {
    let w = f64::from(width);
    let h = f64::from(height);
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    let wing_h = 56.0_f64.min(h * 0.56);
    let lift = (h - wing_h - 4.0).clamp(0.0, 50.0);
    let half_span = (w * 0.28).clamp(130.0, 210.0);
    let cx = w * 0.5;
    let x0 = (cx - half_span).max(0.0);
    let x1 = (cx + half_span).min(w);
    let top_flat = h - wing_h;
    let top_apex = top_flat - lift;
    let bot_apex = h - lift;
    let cp = (x1 - x0) * 0.22;

    let pal = active_deck_palette();
    let (tr, tg, tb) = pal.top;
    let (br, bg, bb) = pal.bottom;
    let (ar, ag, ab) = pal.border;

    // Closed full-width band whose center smoothly arches up over the bottom-center dock orb.
    cr.new_path();
    cr.move_to(0.0, top_flat);
    cr.line_to(x0, top_flat);
    cr.curve_to(x0 + cp, top_flat, cx - cp, top_apex, cx, top_apex);
    cr.curve_to(cx + cp, top_apex, x1 - cp, top_flat, x1, top_flat);
    cr.line_to(w, top_flat);
    cr.line_to(w, h);
    cr.line_to(x1, h);
    cr.curve_to(x1 - cp, h, cx + cp, bot_apex, cx, bot_apex);
    cr.curve_to(cx - cp, bot_apex, x0 + cp, h, x0, h);
    cr.line_to(0.0, h);
    cr.close_path();

    let grad = gtk::cairo::LinearGradient::new(0.0, top_apex, 0.0, h);
    grad.add_color_stop_rgba(0.0, tr, tg, tb, 0.94);
    grad.add_color_stop_rgba(1.0, br, bg, bb, 0.97);
    let _ = cr.set_source(&grad);
    let _ = cr.fill();

    // Crisp hairline accent border tracing the top wing + smooth center arch.
    cr.new_path();
    cr.move_to(0.0, top_flat + 0.5);
    cr.line_to(x0, top_flat + 0.5);
    cr.curve_to(x0 + cp, top_flat + 0.5, cx - cp, top_apex + 0.5, cx, top_apex + 0.5);
    cr.curve_to(cx + cp, top_apex + 0.5, x1 - cp, top_flat + 0.5, x1, top_flat + 0.5);
    cr.line_to(w, top_flat + 0.5);
    cr.set_source_rgba(ar, ag, ab, 0.36);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Subtle inner rim under the center arch above the dock launcher orb.
    cr.new_path();
    cr.move_to(x0, h - 0.5);
    cr.curve_to(x0 + cp, h - 0.5, cx - cp, bot_apex - 0.5, cx, bot_apex - 0.5);
    cr.curve_to(cx + cp, bot_apex - 0.5, x1 - cp, h - 0.5, x1, h - 0.5);
    cr.set_source_rgba(ar, ag, ab, 0.24);
    cr.set_line_width(1.0);
    let _ = cr.stroke();
}

struct DeckWidgets {
    wrap: gtk::Overlay,
    bar: gtk::Box,
    controls: gtk::Box,
    prev: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
    seek_back: gtk::Button,
    seek_fwd: gtk::Button,
    mute: gtk::ToggleButton,
    time: gtk::Label,
}

fn build_deck() -> DeckWidgets {
    let wrap = gtk::Overlay::builder()
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::End)
        .hexpand(true)
        .height_request(112)
        .css_classes(["player-deck-wrap"])
        .build();

    let backdrop = gtk::DrawingArea::builder().hexpand(true).vexpand(true).can_target(false).build();
    backdrop.set_draw_func(|_, cr, w, h| draw_arched_deck_bg(cr, w, h));
    wrap.set_child(Some(&backdrop));

    let deck = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Fill)
        .valign(gtk::Align::End)
        .hexpand(true)
        .css_classes(["player-deck"])
        .build();

    let controls = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(14)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .hexpand(true)
        .build();
    let prev = gtk::Button::builder()
        .icon_name("media-skip-backward-symbolic")
        .tooltip_text("Previous")
        .valign(gtk::Align::End)
        .css_classes(["player-transport", "arch-shoulder"])
        .build();
    prev.update_property(&[gtk::accessible::Property::Label("Previous Track")]);

    let seek_back = gtk::Button::builder()
        .icon_name("media-seek-backward-symbolic")
        .tooltip_text("Seek Back 5s")
        .valign(gtk::Align::End)
        .css_classes(["player-transport", "arch-mid"])
        .build();
    seek_back.update_property(&[gtk::accessible::Property::Label("Seek Backward")]);

    let play = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic")
        .tooltip_text("Play (Space)")
        .valign(gtk::Align::End)
        .css_classes(["player-transport", "primary-play"])
        .build();
    play.update_property(&[gtk::accessible::Property::Label("Play")]);

    let seek_fwd = gtk::Button::builder()
        .icon_name("media-seek-forward-symbolic")
        .tooltip_text("Seek Forward 5s")
        .valign(gtk::Align::End)
        .css_classes(["player-transport", "arch-mid"])
        .build();
    seek_fwd.update_property(&[gtk::accessible::Property::Label("Seek Forward")]);

    let next = gtk::Button::builder()
        .icon_name("media-skip-forward-symbolic")
        .tooltip_text("Next")
        .valign(gtk::Align::End)
        .css_classes(["player-transport", "arch-shoulder"])
        .build();
    next.update_property(&[gtk::accessible::Property::Label("Next Track")]);

    let mute = gtk::ToggleButton::builder()
        .icon_name("audio-volume-high-symbolic")
        .tooltip_text("Mute (M)")
        .valign(gtk::Align::End)
        .css_classes(["player-transport", "player-mute-wing"])
        .build();
    mute.update_property(&[gtk::accessible::Property::Label("Mute")]);

    let time = gtk::Label::builder().label("0:00 / 0:00").valign(gtk::Align::End).css_classes(["player-time"]).build();

    for w in [&prev, &seek_back, &play, &seek_fwd, &next] {
        controls.append(w);
    }
    deck.append(&time);
    deck.append(&controls);
    deck.append(&mute);
    wrap.add_overlay(&deck);
    DeckWidgets { wrap, bar: deck, controls, prev, play, next, seek_back, seek_fwd, mute, time }
}
