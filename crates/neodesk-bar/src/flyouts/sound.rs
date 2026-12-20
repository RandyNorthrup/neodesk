// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The sound flyout of the volume item (`neodesk.bar.flyouts.sound`).
//!
//! ```text
//! NOW PLAYING  active MPRIS2 player card (title, artist, previous / play-pause / next) when a player is running
//! VOLUME       sliders for the current output and microphone with clickable mute icons; they apply as you drag
//! APP VOLUMES  per-application playback stream sliders (`Stream/Output/Audio`) when apps are playing audio
//! OUTPUT       speakers, headphone jack, Bluetooth and USB outputs; choose one to make it the default
//! INPUT        microphones; choose one to make it the default
//! ```
//!
//! The devices and streams come from the bar's own PipeWire connection (`audio::Audio`) and changes go through it, so
//! nothing is started to open the flyout or to change a device; while it is open it follows the devices and MPRIS2.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{gio, pango};
use neodesk_services::players::{MediaState, PLAYING, Players};

use super::frame::{Action, Anchor, Column, Control, ControlMute, Item, Menu, MenuSpec, Section, cells, label};
use crate::audio::{self, Audio, Device};

/// The flyout's layer namespace.
pub const NAME: &str = "audio-menu";
const TITLE: &str = "Sound";
const PLACEHOLDER: &str = "Search Outputs & Inputs";
const APP_VOLUMES_TITLE: &str = "APP VOLUMES";
/// The table's columns (compact 3-column layout matching the 400 px uniform flyout width).
pub const COLUMNS: [Column; 3] =
    [Column::name("name"), Column::dim("detail").with_max_chars(14), Column::meter("volume")];

const DEFAULT_RESTORE_VOLUME: i64 = 50;

/// Compute `(shown_slider_value, restore_value)` for a device volume and mute flag.
///
/// While muted, the slider snaps to `0` while keeping the prior non-zero level (or `DEFAULT_RESTORE_VOLUME`)
/// ready to snap back when unmuted.
#[must_use]
pub const fn mute_slider_values(percent: i64, muted: bool) -> (i64, i64) {
    let shown = if muted { 0 } else { percent };
    let restore = if percent > 0 { percent } else { DEFAULT_RESTORE_VOLUME };
    (shown, restore)
}

/// Compact detail text for a device row: `"Muted"` when muted, else codec/port detail, else device kind.
#[must_use]
pub fn device_detail(kind: &str, detail: &str, muted: bool) -> String {
    if muted {
        "Muted".to_owned()
    } else if !detail.is_empty() {
        detail.to_owned()
    } else {
        kind.to_owned()
    }
}

/// Format MPRIS2 player metadata for the Now Playing card: `(player_badge, title, artist, is_playing)`.
#[must_use]
pub fn format_now_playing(state: &MediaState) -> (String, String, String, bool) {
    let badge = if state.player.is_empty() { "MEDIA".to_owned() } else { state.player.to_uppercase() };
    let title = if state.title.is_empty() {
        if state.player.is_empty() { "Nothing Playing".to_owned() } else { state.player.clone() }
    } else {
        state.title.clone()
    };
    (badge, title, state.artist.clone(), state.status == PLAYING)
}

pub use crate::audio::describe;

fn level(device: &Device) -> (i64, bool) {
    device.volume.map_or((0, false), |v| (v.percent, v.muted))
}

/// Per-application playback volume sliders for active `Stream/Output/Audio` streams.
#[must_use]
pub fn build_app_controls(output: &Rc<Audio>) -> Vec<Control> {
    let devices = output.devices.borrow().clone();
    let mut streams: Vec<&Device> = devices.iter().filter(|d| d.media_class == audio::STREAM_OUTPUT).collect();
    streams.sort_by_key(|d| (d.description.to_lowercase(), d.id));
    streams
        .into_iter()
        .map(|stream| {
            let raw_name =
                if stream.description.is_empty() { stream.name.as_str() } else { stream.description.as_str() };
            let name = neodesk_core::text::format_device_name(raw_name);
            let (percent, muted) = level(stream);
            let id = stream.id;
            let setter = Rc::clone(output);
            let toggler = Rc::clone(output);
            let (shown_value, restore_value) = mute_slider_values(percent, muted);
            Control::new(&name, shown_value, Rc::new(move |value| setter.set_volume(id, value)))
                .with_key(&format!("stream-{id}"))
                .with_mute(ControlMute {
                    icon: "audio-volume-high-symbolic",
                    muted_icon: "audio-volume-muted-symbolic",
                    muted,
                    restore_value,
                    on_toggle: Rc::new(move |now_muted| toggler.set_muted(id, now_muted)),
                })
        })
        .collect()
}

/// The flyout's sections and sliders for the devices as they are now.
#[must_use]
pub fn build(output: &Rc<Audio>) -> (Vec<Section>, Vec<Control>) {
    let devices = output.devices.borrow().clone();
    let outputs: Vec<&Device> = devices.iter().filter(|d| d.media_class == audio::SINK).collect();
    let inputs: Vec<&Device> = devices.iter().filter(|d| d.media_class == audio::SOURCE).collect();
    let (out_default, in_default) = (output.default(audio::SINK), output.default(audio::SOURCE));
    let section = |title: &str, group: &[&Device], default: Option<&Device>, empty: &str| -> Section {
        let mut part = Section::new(title, None);
        let default_name = default.map(|d| d.name.clone());
        let mut sorted: Vec<&&Device> = group.iter().collect();
        sorted.sort_by_key(|d| (Some(&d.name) != default_name.as_ref(), describe(d).1.to_lowercase()));
        for device in sorted {
            let (kind, name, detail) = describe(device);
            let (percent, muted) = level(device);
            let compact_detail = device_detail(&kind, &detail, muted);
            let row = cells(&[("name", &name), ("detail", &compact_detail), ("volume", &format!("{percent}%"))]);
            let (chooser, id): (Rc<Audio>, u32) = (Rc::clone(output), device.id);
            let action: Action = Rc::new(move || chooser.set_default(id));
            part.items.push(
                Item::new(row, Some(action))
                    .active(Some(&device.name) == default_name.as_ref())
                    .meters(&[("volume", Some(percent))])
                    .key(&device.name),
            );
        }
        if group.is_empty() {
            part.items.push(Item::new(label(empty), None));
        }
        part
    };
    let mut sections = vec![
        section("OUTPUT", &outputs, out_default.as_ref(), "No Outputs Found"),
        section("INPUT", &inputs, in_default.as_ref(), "No Microphones Found"),
    ];
    let bt_codecs = audio::list_bluetooth_codecs();
    if !bt_codecs.is_empty() {
        let mut codec_sec = Section::new("BLUETOOTH AUDIO CODEC", None);
        for opt in bt_codecs {
            let name = format!("{} · {}", opt.device_name, opt.label);
            let status = if opt.active { "Active" } else { "" };
            let row = cells(&[("name", &name), ("detail", opt.quality), ("volume", status)]);
            let card = opt.card_name;
            let profile = opt.profile_name;
            let key = format!("bt-codec-{card}-{profile}");
            let action: Action = Rc::new(move || {
                let _ = audio::set_bluetooth_codec(&card, &profile);
            });
            codec_sec.items.push(Item::new(row, Some(action)).active(opt.active).key(&key));
        }
        sections.push(codec_sec);
    }
    let mut controls = Vec::new();
    for (default, noun, icon, muted_icon) in [
        (out_default.as_ref(), "output", "audio-volume-high-symbolic", "audio-volume-muted-symbolic"),
        (in_default.as_ref(), "microphone", "audio-input-microphone-symbolic", "microphone-sensitivity-muted-symbolic"),
    ] {
        let Some(default) = default else { continue };
        let (percent, muted) = level(default);
        let id = default.id;
        let setter = Rc::clone(output);
        let toggler = Rc::clone(output);
        let (shown_value, restore_value) = mute_slider_values(percent, muted);
        controls.push(
            Control::new(
                if noun == "output" { "Output" } else { "Microphone" },
                shown_value,
                Rc::new(move |value| setter.set_volume(id, value)),
            )
            .without_label()
            .with_mute(ControlMute {
                icon,
                muted_icon,
                muted,
                restore_value,
                on_toggle: Rc::new(move |now_muted| toggler.set_muted(id, now_muted)),
            }),
        );
    }
    (sections, controls)
}

struct NowPlayingCard {
    players: Rc<Players<gio::DBusConnection>>,
    container: gtk4::Box,
    app_label: gtk4::Label,
    title_label: gtk4::Label,
    artist_label: gtk4::Label,
    play_pause: gtk4::Button,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

impl NowPlayingCard {
    fn connect() -> Option<Rc<Self>> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let players = Rc::new(Players::new(bus));
        let container = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
        container.add_css_class("now-playing");
        container.set_visible(false);

        let info = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(1).hexpand(true).build();
        let app_label = gtk4::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
        app_label.add_css_class("now-playing-app");
        let title_label =
            gtk4::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
        title_label.add_css_class("now-playing-title");
        let artist_label =
            gtk4::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).width_chars(1).build();
        artist_label.add_css_class("now-playing-artist");
        info.append(&app_label);
        info.append(&title_label);
        info.append(&artist_label);
        container.append(&info);

        let buttons = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .valign(gtk4::Align::Center)
            .build();
        let prev = media_button("media-skip-backward-symbolic", "Previous track");
        let play_pause = media_button("media-playback-start-symbolic", "Play or pause");
        let next = media_button("media-skip-forward-symbolic", "Next track");
        buttons.append(&prev);
        buttons.append(&play_pause);
        buttons.append(&next);
        container.append(&buttons);

        let card = Rc::new(Self {
            players,
            container,
            app_label,
            title_label,
            artist_label,
            play_pause,
            subscription: RefCell::new(None),
        });
        for (button, command) in [(prev, "previous"), (card.play_pause.clone(), "play-pause"), (next, "next")] {
            let weak = Rc::downgrade(&card);
            button.connect_clicked(move |_| {
                if let Some(card) = weak.upgrade() {
                    let _ = card.players.control(command);
                    card.refresh();
                }
            });
        }
        card.refresh();
        Some(card)
    }

    fn widget(&self) -> gtk4::Widget {
        self.container.clone().upcast()
    }

    fn refresh(&self) {
        let Ok(Some(name)) = self.players.current() else {
            self.container.set_visible(false);
            return;
        };
        let state = self.players.state(&name);
        let (badge, title, artist, playing) = format_now_playing(&state);
        self.app_label.set_label(&badge);
        self.title_label.set_label(&title);
        self.artist_label.set_label(&artist);
        self.artist_label.set_visible(!artist.is_empty());
        self.play_pause.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        let tip = if playing { "Pause" } else { "Play" };
        self.play_pause.set_tooltip_text(Some(tip));
        self.play_pause.update_property(&[gtk4::accessible::Property::Label(tip)]);
        self.container.set_visible(true);
    }

    fn follow(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let sub = self.players.follow(move |_| {
            if let Some(card) = weak.upgrade() {
                card.refresh();
            }
        });
        self.subscription.replace(Some(sub));
    }

    fn stop(&self) {
        self.subscription.borrow_mut().take();
    }
}

fn media_button(icon: &str, label: &str) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name(icon);
    btn.add_css_class("icon-button");
    btn.set_tooltip_text(Some(label));
    btn.update_property(&[gtk4::accessible::Property::Label(label)]);
    btn
}

/// The sound flyout, following the devices and media players while it is open.
pub struct SoundFlyout {
    output: Rc<Audio>,
    now_playing: Option<Rc<NowPlayingCard>>,
    /// The menu.
    pub menu: Menu,
    listener: Cell<Option<u64>>,
}

impl SoundFlyout {
    /// The flyout for `output`'s devices, hanging from `anchor`.
    #[must_use]
    pub fn new(output: Rc<Audio>, anchor: Option<Anchor>) -> Rc<Self> {
        let (sections, controls) = build(&output);
        let app_controls = build_app_controls(&output);
        let now_playing = NowPlayingCard::connect();
        let mut spec = MenuSpec::new(TITLE, PLACEHOLDER, &COLUMNS, sections);
        spec.controls = controls;
        spec.controls_title = Some("VOLUME".to_owned());
        spec.extra_controls = app_controls;
        spec.extra_controls_title = Some(APP_VOLUMES_TITLE.to_owned());
        spec.top_widget = now_playing.as_ref().map(|card| card.widget());
        spec.settings_page = Some("sound");
        let flyout =
            Rc::new(Self { output, now_playing, menu: Menu::new(NAME, anchor, spec), listener: Cell::new(None) });
        let weak = Rc::downgrade(&flyout);
        flyout.menu.flyout().on_close(Rc::new(move |action| {
            if let Some(flyout) = weak.upgrade() {
                if let Some(key) = flyout.listener.take() {
                    flyout.output.listeners.remove(key);
                }
                if let Some(card) = &flyout.now_playing {
                    card.stop();
                }
            }
            if let Some(action) = action {
                action();
            }
        }));
        flyout
    }

    /// Show it, and start following the devices and MPRIS2 media players.
    pub fn open(self: &Rc<Self>) {
        if let Some(card) = &self.now_playing {
            card.refresh();
            card.follow();
        }
        let weak = Rc::downgrade(self);
        let key = self.output.listeners.add(Rc::new(move || {
            if let Some(flyout) = weak.upgrade() {
                let (sections, controls) = build(&flyout.output);
                let app_controls = build_app_controls(&flyout.output);
                let states: Vec<(i64, Option<(bool, i64)>)> =
                    controls.iter().map(|c| (c.value, c.mute.as_ref().map(|m| (m.muted, m.restore_value)))).collect();
                flyout.menu.update(&sections, &[], None);
                flyout.menu.update_controls(&states);
                flyout.menu.sync_extra_controls(Some(APP_VOLUMES_TITLE), &app_controls);
            }
        }));
        self.listener.set(Some(key));
        self.menu.open();
    }

    /// Whether it still follows the devices.
    #[must_use]
    pub fn following(&self) -> bool {
        self.listener.get().is_some_and(|key| self.output.listeners.contains(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::VolumeState;

    #[test]
    fn muted_slider_snaps_to_zero_and_keeps_prior_level() {
        assert_eq!(mute_slider_values(73, false), (73, 73));
        assert_eq!(mute_slider_values(73, true), (0, 73));
        assert_eq!(mute_slider_values(0, true), (0, DEFAULT_RESTORE_VOLUME));
        assert_eq!(mute_slider_values(0, false), (0, DEFAULT_RESTORE_VOLUME));
    }

    #[test]
    fn compact_device_detail_prefers_muted_then_codec_then_kind() {
        assert_eq!(device_detail("Bluetooth", "AAC", true), "Muted");
        assert_eq!(device_detail("Bluetooth", "AAC", false), "AAC");
        assert_eq!(device_detail("Speakers", "", false), "Speakers");
    }

    #[test]
    fn now_playing_formats_badge_title_artist_and_playing_flag() {
        let playing = MediaState {
            status: "Playing".to_owned(),
            title: "Midnight City".to_owned(),
            artist: "M83".to_owned(),
            player: "Spotify".to_owned(),
        };
        assert_eq!(
            format_now_playing(&playing),
            ("SPOTIFY".to_owned(), "Midnight City".to_owned(), "M83".to_owned(), true)
        );
        let paused_no_title = MediaState {
            status: "Paused".to_owned(),
            title: String::new(),
            artist: String::new(),
            player: "Firefox".to_owned(),
        };
        assert_eq!(
            format_now_playing(&paused_no_title),
            ("FIREFOX".to_owned(), "Firefox".to_owned(), String::new(), false)
        );
    }

    #[test]
    fn app_volume_controls_collect_only_playback_streams_sorted_by_name() {
        let audio = Audio::new(Rc::new(|| {}));
        audio.devices.replace(vec![
            Device {
                id: 10,
                name: "alsa_output.pci".to_owned(),
                description: "MacBook Speakers".to_owned(),
                media_class: audio::SINK.to_owned(),
                volume: Some(VolumeState { percent: 50, muted: false }),
                ..Device::default()
            },
            Device {
                id: 22,
                name: "spotify".to_owned(),
                description: "Spotify".to_owned(),
                media_class: audio::STREAM_OUTPUT.to_owned(),
                volume: Some(VolumeState { percent: 80, muted: false }),
                ..Device::default()
            },
            Device {
                id: 19,
                name: "firefox".to_owned(),
                description: "Firefox".to_owned(),
                media_class: audio::STREAM_OUTPUT.to_owned(),
                volume: Some(VolumeState { percent: 65, muted: true }),
                ..Device::default()
            },
        ]);
        let controls = build_app_controls(&audio);
        assert_eq!(controls.len(), 2);
        assert_eq!(controls[0].label, "Firefox");
        assert_eq!(controls[0].key, "stream-19");
        assert_eq!(controls[0].value, 0);
        assert!(controls[0].mute.as_ref().is_some_and(|m| m.muted && m.restore_value == 65));
        assert_eq!(controls[1].label, "Spotify");
        assert_eq!(controls[1].key, "stream-22");
        assert_eq!(controls[1].value, 80);
    }
}
