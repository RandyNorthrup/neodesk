// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Sound page: output and input devices, volume, mute, input level; apps, balance, profiles, priority
//! (`neodesk.settings.pages.sound`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::settings::connected::backends::sound::{self as snd, Card, Device, InputMeter, Snapshot, Sound, Stream};
use crate::settings::controls::build::{choice, group, items, slider, toggle};
use crate::settings::controls::{Control, Meter, PageSpec, Res, Section, SettingError, get, set};
use crate::settings::interface::Interface;

/// One pw-dump serves every control of a refresh.
pub const SNAPSHOT_TTL: Duration = Duration::from_millis(250);
/// The sliders' scale.
pub const PERCENT: f64 = 100.0;
/// The balance slider's half range.
pub const BALANCE_RANGE: f64 = 100.0;
/// The alert sounds' settings.
pub const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";

/// One label per stream; apps with several streams are numbered.
#[must_use]
pub fn app_labels(streams: &[Stream]) -> Vec<String> {
    let mut totals: HashMap<&str, usize> = HashMap::new();
    for stream in streams {
        *totals.entry(stream.app.as_str()).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    streams
        .iter()
        .map(|stream| {
            let count = seen.entry(stream.app.as_str()).or_default();
            *count += 1;
            if totals[stream.app.as_str()] > 1 { format!("{} {count}", stream.app) } else { stream.app.clone() }
        })
        .collect()
}

/// Python's `int(text)` for a menu value.
fn number(text: &str) -> Res<i64> {
    neodesk_core::pyvalue::to_int(&serde_json::Value::String(text.to_owned())).map_err(SettingError)
}

/// The page's settings and their backends.
pub struct SoundPage {
    sound: Sound,
    alerts: Interface,
    meter: Rc<dyn InputMeter>,
    snapshot: RefCell<Option<(Snapshot, Instant)>>,
}

impl SoundPage {
    /// `alerts` is org.gnome.desktop.sound; `meter` reads the input level.
    #[must_use]
    pub fn new(sound: Sound, alerts: Interface, meter: Rc<dyn InputMeter>) -> Rc<Self> {
        Rc::new(Self { sound, alerts, meter, snapshot: RefCell::new(None) })
    }

    /// The alert sounds' settings.
    #[must_use]
    pub fn alerts(&self) -> &Interface {
        &self.alerts
    }

    /// The current PipeWire state (one read per refresh).
    ///
    /// # Errors
    /// pw-dump failed or printed something unreadable.
    pub fn state(&self) -> Res<Snapshot> {
        let now = Instant::now();
        if let Some((snapshot, read_at)) = self.snapshot.borrow().as_ref()
            && now.duration_since(*read_at) <= SNAPSHOT_TTL
        {
            return Ok(snapshot.clone());
        }
        let snapshot = self.sound.snapshot()?;
        self.snapshot.replace(Some((snapshot.clone(), now)));
        Ok(snapshot)
    }

    fn changed(&self) {
        self.snapshot.replace(None);
    }

    /// Outputs or inputs, the default first.
    ///
    /// # Errors
    /// As [`Self::state`].
    pub fn devices(&self, kind: &str) -> Res<Vec<Device>> {
        let mut found: Vec<Device> = self.state()?.devices.into_iter().filter(|d| d.kind == kind).collect();
        found.sort_by(|a, b| {
            (!a.default, a.description.to_lowercase()).cmp(&(!b.default, b.description.to_lowercase()))
        });
        Ok(found)
    }

    /// The default output or input.
    ///
    /// # Errors
    /// There is none, or as [`Self::state`].
    pub fn current(&self, kind: &str) -> Res<Device> {
        self.devices(kind)?
            .into_iter()
            .next()
            .ok_or_else(|| SettingError::new(if kind == snd::OUTPUT { "no output device" } else { "no input device" }))
    }

    fn device_volume(&self, kind: &str) -> Res<f64> {
        Ok(self.devices(kind)?.first().map_or(0.0, |d| percent(d.volume())))
    }

    fn set_default(&self, device_id: &str) -> Res<()> {
        self.sound.set_default(number(device_id)?)?;
        self.changed();
        Ok(())
    }

    fn set_volume(&self, node_id: i64, percent: f64) -> Res<()> {
        self.sound.set_volume(node_id, percent / PERCENT)?;
        self.changed();
        Ok(())
    }

    fn set_mute(&self, node_id: i64, muted: bool) -> Res<()> {
        self.sound.set_mute(node_id, muted)?;
        self.changed();
        Ok(())
    }

    fn set_balance(&self, value: f64) -> Res<()> {
        self.sound.set_balance(&self.current(snd::OUTPUT)?, value / BALANCE_RANGE)?;
        self.changed();
        Ok(())
    }

    /// Listen to the default input while the page is on screen (not when PipeWire cannot be read: the Python
    /// page's start failed there).
    pub fn start_meter(&self) {
        let Ok(devices) = self.devices(snd::INPUT) else { return };
        self.meter.start(devices.first().map_or("", |d| d.name.as_str()));
    }

    /// Device, volume and mute for outputs or inputs.
    #[must_use]
    pub fn device_section(self: &Rc<Self>, kind: &'static str) -> Section {
        let word = if kind == snd::OUTPUT { "Output" } else { "Input" };
        let p = || Rc::clone(self);
        let (listed, current, chooser, volume, set_vol, muted, set_muted) = (p(), p(), p(), p(), p(), p(), p());
        let mut controls = vec![
            choice(
                &format!("{word} device"),
                get(move || {
                    Ok(listed.devices(kind)?.iter().map(|d| (d.id.to_string(), d.description.clone())).collect())
                }),
                get(move || Ok(current.devices(kind)?.first().map_or_default(|d| d.id.to_string()))),
                set(move |id: String| chooser.set_default(&id)),
                "",
            ),
            slider(
                &format!("{word} volume"),
                0.0,
                snd::MAX_VOLUME * PERCENT,
                1.0,
                get(move || volume.device_volume(kind)),
                set(move |v| set_vol.set_volume(set_vol.current(kind)?.id, v)),
                " %",
                "",
            ),
            toggle(
                &format!("Mute {}", word.to_lowercase()),
                get(move || Ok(muted.devices(kind)?.first().is_some_and(|d| d.muted))),
                set(move |v| set_muted.set_mute(set_muted.current(kind)?.id, v)),
                "",
            ),
        ];
        if kind == snd::INPUT {
            let (starting, stopping) = (p(), p());
            controls.push(Control::Meter(Meter {
                label: "Input level".to_owned(),
                level: self.meter.level(),
                start: Rc::new(move || starting.start_meter()),
                stop: Rc::new(move || stopping.meter.stop()),
                description: "Speak to check the microphone".to_owned(),
            }));
        }
        Section::new(word, controls)
    }

    /// A volume slider and a mute switch per app playing sound.
    ///
    /// # Errors
    /// As [`Self::state`].
    pub fn app_controls(self: &Rc<Self>) -> Res<Vec<Control>> {
        let streams = self.state()?.streams;
        let labels = app_labels(&streams);
        Ok(streams.into_iter().zip(labels).flat_map(|(stream, label)| self.app(stream, &label)).collect())
    }

    fn app(self: &Rc<Self>, stream: Stream, label: &str) -> Vec<Control> {
        let id = stream.id;
        let current = {
            let page = Rc::clone(self);
            // re-read, so a refresh shows changes made elsewhere
            Rc::new(move || -> Res<Stream> {
                Ok(page.state()?.streams.into_iter().find(|s| s.id == id).unwrap_or_else(|| stream.clone()))
            })
        };
        let (volume, muted) = (Rc::clone(&current), current);
        let (set_vol, set_muted) = (Rc::clone(self), Rc::clone(self));
        vec![
            slider(
                label,
                0.0,
                snd::MAX_VOLUME * PERCENT,
                1.0,
                get(move || Ok(percent(volume()?.volume))),
                set(move |v| set_vol.set_volume(id, v)),
                " %",
                "",
            )
            .with_key(format!("stream:{id}:volume")),
            toggle(
                &format!("Mute {label}"),
                get(move || Ok(muted()?.muted)),
                set(move |v| set_muted.set_mute(id, v)),
                "",
            )
            .with_key(format!("stream:{id}:mute")),
        ]
    }

    /// A profile choice per card with more than one usable profile (only Bluetooth ones, or none of them).
    ///
    /// # Errors
    /// As [`Self::state`].
    pub fn profile_controls(self: &Rc<Self>, bluetooth: Option<bool>) -> Res<Vec<Control>> {
        Ok(self
            .state()?
            .cards
            .into_iter()
            .filter(|card| {
                card.profiles.iter().filter(|p| p.available).count() > 1
                    && bluetooth.is_none_or(|b| b == card.bluetooth)
            })
            .map(|card| self.profile(card))
            .collect())
    }

    fn profile(self: &Rc<Self>, card: Card) -> Control {
        let (id, label) = (card.id, format!("{} profile", card.description));
        let current = {
            let page = Rc::clone(self);
            Rc::new(move || -> Res<Card> {
                Ok(page.state()?.cards.into_iter().find(|k| k.id == id).unwrap_or_else(|| card.clone()))
            })
        };
        let (listed, active, setting) = (Rc::clone(&current), current, Rc::clone(self));
        choice(
            &label,
            get(move || {
                Ok(listed()?
                    .profiles
                    .into_iter()
                    .filter(|p| p.available)
                    .map(|p| (p.index.to_string(), p.description))
                    .collect())
            }),
            get(move || Ok(active()?.active.map_or_else(|| "None".to_owned(), |a| a.to_string()))),
            set(move |index: String| {
                setting.sound.set_profile(id, number(&index)?)?;
                setting.changed();
                Ok(())
            }),
            "",
        )
        .with_key(format!("card:{id}:profile"))
    }

    /// Saved preference order, then outputs not ordered yet.
    ///
    /// # Errors
    /// As [`Self::state`].
    pub fn priority(&self) -> Res<Vec<String>> {
        let mut names = self.sound.priority();
        let present: Vec<String> = self
            .state()?
            .devices
            .into_iter()
            .filter(|d| d.kind == snd::OUTPUT && !names.contains(&d.name))
            .map(|d| d.name)
            .collect();
        names.extend(present);
        Ok(names)
    }

    /// A device name for people.
    ///
    /// # Errors
    /// As [`Self::state`].
    pub fn describe(&self, name: &str) -> Res<String> {
        Ok(self
            .state()?
            .devices
            .into_iter()
            .find(|d| d.name == name)
            .map_or_else(|| format!("{name} (not connected)"), |d| d.description))
    }

    fn set_priority(&self, names: &[String]) -> Res<()> {
        self.sound.set_priority(names)?;
        self.changed();
        Ok(())
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        vec![self.device_section(snd::OUTPUT), self.device_section(snd::INPUT)]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let p = || Rc::clone(self);
        let (apps, balance, set_balance, profiles, order, reorder, describe) = (p(), p(), p(), p(), p(), p(), p());
        let (alerts, set_alerts, feedback, set_feedback) = (p(), p(), p(), p());
        vec![
            Section::new(
                "Apps",
                vec![group("App volumes", get(move || apps.app_controls()), "No app is playing sound", "")],
            ),
            Section::new(
                "Output",
                vec![slider(
                    "Balance",
                    -BALANCE_RANGE,
                    BALANCE_RANGE,
                    1.0,
                    get(move || {
                        Ok(match balance.devices(snd::OUTPUT)?.first() {
                            Some(device) => as_float(snd::py_round(device.balance() * BALANCE_RANGE)),
                            None => 0.0,
                        })
                    }),
                    set(move |v| set_balance.set_balance(v)),
                    "",
                    "Left (-100) to right (100)",
                )],
            ),
            Section::new(
                "Profiles",
                vec![group(
                    "Device profiles",
                    get(move || profiles.profile_controls(Some(false))),
                    "No device has a choice",
                    "",
                )],
            ),
            Section::new(
                "Device priority",
                vec![items(
                    "Preferred outputs",
                    get(move || order.priority()),
                    set(move |names: Vec<String>| reorder.set_priority(&names)),
                    Some(Rc::new(move |name: &str| describe.describe(name))),
                    true,
                    "The first connected one becomes the default (sound restarts briefly)",
                )],
            ),
            Section::new(
                "Alert sounds",
                vec![
                    toggle(
                        "Alert sounds",
                        get(move || alerts.alerts.get_bool("event-sounds")),
                        set(move |v| set_alerts.alerts.set_bool("event-sounds", v)),
                        "",
                    ),
                    toggle(
                        "Sounds for input feedback",
                        get(move || feedback.alerts.get_bool("input-feedback-sounds")),
                        set(move |v| set_feedback.alerts.set_bool("input-feedback-sounds", v)),
                        "",
                    ),
                ],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "sound",
            "Sound",
            "audio-volume-high-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

/// A whole number of percent as the slider's value.
#[allow(clippy::cast_precision_loss)] // percentages
fn as_float(value: i64) -> f64 {
    value as f64
}

/// A cubic volume in whole percent (Python's `round(volume * 100)`).
fn percent(volume: f64) -> f64 {
    as_float(snd::py_round(volume * PERCENT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::connected::fakes::{
        FakeMeter, Recorder, change, children, control, options_of, pipewire_dump, read,
    };
    use crate::settings::structure;

    fn page(dump: &str) -> (Rc<SoundPage>, Recorder, Rc<FakeMeter>, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let recorder = Recorder::new(dump);
        let meter = Rc::new(FakeMeter::default());
        let sound = Sound::new(home.path(), recorder.runner());
        let page = SoundPage::new(sound, Interface::in_memory(SOUND_SCHEMA), Rc::clone(&meter) as Rc<dyn InputMeter>);
        (page, recorder, meter, home)
    }

    fn calls(lists: &[&[&str]]) -> Vec<Vec<String>> {
        lists.iter().map(|l| l.iter().map(|s| (*s).to_owned()).collect()).collect()
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (page, _, _, _home) = page(&pipewire_dump());
        assert_eq!(structure::render(&page.spec()), structure::golden("sound"));
    }

    #[test]
    fn basic_controls_change_their_real_setting() {
        let (page, recorder, _, _home) = page(&pipewire_dump());
        let spec = page.spec();
        assert_eq!(options_of(&control(&spec, "Output device"))[0], ("60".into(), "Speakers".into()));
        assert_eq!(read(&control(&spec, "Output device")), Ok("60".into()));
        change(&control(&spec, "Output device"), "63").unwrap();
        assert_eq!(read(&control(&spec, "Output volume")), Ok("40".into()));
        change(&control(&spec, "Output volume"), "75").unwrap();
        change(&control(&spec, "Mute output"), "true").unwrap();
        assert_eq!(read(&control(&spec, "Input device")), Ok("62".into()));
        assert_eq!(read(&control(&spec, "Mute input")), Ok("false".into()));
        change(&control(&spec, "Input volume"), "150").unwrap();
        assert_eq!(
            recorder.calls(),
            calls(&[
                &["wpctl", "set-default", "63"],
                &["wpctl", "set-volume", "60", "0.75"],
                &["wpctl", "set-mute", "60", "1"],
                &["wpctl", "set-volume", "62", "1.50"],
            ])
        );
    }

    #[test]
    fn the_meter_listens_to_the_default_input() {
        let (page, _, meter, _home) = page(&pipewire_dump());
        let Control::Meter(level) = control(&page.spec(), "Input level") else { panic!("not a meter") };
        (level.start)();
        assert!((level.level.get() - 0.25).abs() < f64::EPSILON);
        assert_eq!(*meter.targets.borrow(), ["alsa_input.mic"]);
        (level.stop)();
        assert!(level.level.get().abs() < f64::EPSILON);
    }

    #[test]
    fn app_volumes_are_numbered_and_change_their_own_stream() {
        let (page, recorder, _, _home) = page(&pipewire_dump());
        let apps = children(&control(&page.spec(), "App volumes"));
        let labels: Vec<&str> = apps.iter().map(Control::label).collect();
        assert_eq!(labels, ["Firefox 1", "Mute Firefox 1", "Firefox 2", "Mute Firefox 2", "mpv", "Mute mpv"]);
        assert_eq!(
            (read(&apps[2]), read(&apps[3]), read(&apps[4])),
            (Ok("60".into()), Ok("true".into()), Ok("80".into()))
        );
        change(&apps[2], "30").unwrap();
        change(&apps[5], "true").unwrap();
        assert_eq!(
            recorder.calls(),
            calls(&[&["wpctl", "set-volume", "71", "0.30"], &["wpctl", "set-mute", "72", "1"]])
        );
    }

    #[test]
    fn balance_profiles_and_priority() {
        let (page, recorder, _, _home) = page(&pipewire_dump());
        let spec = page.spec();
        assert_eq!(read(&control(&spec, "Balance")), Ok("0".into()));
        change(&control(&spec, "Balance"), "-50").unwrap();
        let profiles = children(&control(&spec, "Device profiles"));
        assert_eq!(profiles.iter().map(Control::label).collect::<Vec<_>>(), ["Built-in Audio profile"]);
        assert_eq!(read(&profiles[0]), Ok("1".into()));
        change(&profiles[0], "2").unwrap();
        let priority = control(&spec, "Preferred outputs");
        assert_eq!(read(&priority), Ok("alsa_output.speaker|alsa_output.headphones|bluez_output.headphones".into()));
        let Control::Items(items) = &priority else { panic!("not a list") };
        let describe = items.describe.clone().unwrap();
        assert_eq!(describe("bluez_output.headphones"), Ok("Headphones".into()));
        assert_eq!(describe("gone"), Ok("gone (not connected)".into()));
        change(&priority, "bluez_output.headphones|alsa_output.speaker").unwrap();
        assert!(read(&priority).unwrap().starts_with("bluez_output.headphones|alsa_output.speaker"));
        assert_eq!(
            recorder.calls(),
            calls(&[
                &["pactl", "set-sink-volume", "alsa_output.speaker", "40%", "20%"],
                &["wpctl", "set-profile", "40", "2"],
                &["systemctl", "--user", "restart", "wireplumber.service"],
            ])
        );
    }

    #[test]
    fn alert_sounds() {
        let (page, _, _, _home) = page(&pipewire_dump());
        let spec = page.spec();
        for (label, key) in [("Alert sounds", "event-sounds"), ("Sounds for input feedback", "input-feedback-sounds")] {
            let flipped = if read(&control(&spec, label)) == Ok("true".into()) { "false" } else { "true" };
            change(&control(&spec, label), flipped).unwrap();
            assert_eq!(page.alerts().get_bool(key).map(|b| b.to_string()), Ok(flipped.to_owned()));
        }
    }

    #[test]
    fn without_devices_the_page_explains() {
        let (page, _, meter, _home) = page("[]");
        let spec = page.spec();
        assert_eq!(read(&control(&spec, "Output volume")), Ok("0".into()));
        assert_eq!(read(&control(&spec, "Mute output")), Ok("false".into()));
        assert_eq!(read(&control(&spec, "Output device")), Ok(String::new()));
        assert_eq!(change(&control(&spec, "Output volume"), "50"), Err(SettingError::new("no output device")));
        assert_eq!(change(&control(&spec, "Mute input"), "true"), Err(SettingError::new("no input device")));
        assert_eq!(read(&control(&spec, "Balance")), Ok("0".into()));
        let Control::Meter(level) = control(&spec, "Input level") else { panic!("not a meter") };
        (level.start)();
        assert_eq!(*meter.targets.borrow(), [""]);
    }

    #[test]
    fn one_snapshot_serves_a_refresh_and_a_change_reads_again() {
        let (page, recorder, _, _home) = page(&pipewire_dump());
        let reads = Rc::new(std::cell::Cell::new(0));
        let counted = Rc::clone(&reads);
        let inner = recorder.runner();
        let counting: crate::settings::tools::Runner = Rc::new(move |args: &[&str]| {
            if args == ["pw-dump"] {
                counted.set(counted.get() + 1);
            }
            inner(args)
        });
        let home = tempfile::tempdir().unwrap();
        let counted_page = SoundPage::new(
            Sound::new(home.path(), counting),
            Interface::in_memory(SOUND_SCHEMA),
            Rc::new(FakeMeter::default()),
        );
        let spec = counted_page.spec();
        for label in ["Output device", "Output volume", "Mute output", "Input device"] {
            let _ = read(&control(&spec, label));
        }
        assert_eq!(reads.get(), 1, "one pw-dump per refresh");
        change(&control(&spec, "Mute output"), "true").unwrap();
        let _ = read(&control(&spec, "Mute output"));
        assert_eq!(reads.get(), 2, "a change reads PipeWire again");
        drop(page);
    }

    #[test]
    fn apps_with_several_streams_are_numbered() {
        let stream = |app: &str| Stream { id: 1, app: app.to_owned(), volume: 1.0, muted: false };
        let streams = [stream("Firefox"), stream("mpv"), stream("Firefox"), stream("Firefox")];
        assert_eq!(app_labels(&streams), ["Firefox 1", "mpv", "Firefox 2", "Firefox 3"]);
    }
}
