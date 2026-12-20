// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Bluetooth page: on/off, devices (pair, connect, disconnect, forget), battery; visibility, name, trust
//! (`neodesk.settings.pages.bluetooth`).

use std::rc::Rc;

use super::sound::SoundPage;
use crate::settings::connected::backends::bluetooth::BluetoothService;
use crate::settings::controls::build::{action, group, info, rows, text, toggle};
use crate::settings::controls::{Control, PageSpec, Res, Row, RowAction, Section, SettingError, get, set};

/// What the page says without BlueZ.
pub const SERVICE_MISSING: &str = "Bluetooth is not available (systemctl start bluetooth)";
const ICON: &str = "bluetooth-symbolic";

/// The page's settings and their backend.
pub struct BluetoothPage {
    backend: Option<Rc<dyn BluetoothService>>,
    audio: Option<Rc<SoundPage>>,
}

fn set_trust(backend: &Rc<dyn BluetoothService>, path: &str, on: bool) -> Res<String> {
    backend.set_trusted(path, on)?;
    Ok(if on { "Trusted" } else { "No longer trusted" }.to_owned())
}

impl BluetoothPage {
    /// Bind the page; `audio` (the Sound page) supplies the audio quality of connected headphones.
    #[must_use]
    pub fn new(backend: Option<Rc<dyn BluetoothService>>, audio: Option<Rc<SoundPage>>) -> Rc<Self> {
        Rc::new(Self { backend, audio })
    }

    /// The backend (the page only uses it when it exists).
    ///
    /// # Errors
    /// BlueZ is not available.
    pub fn service(&self) -> Res<Rc<dyn BluetoothService>> {
        self.backend.clone().ok_or_else(|| SettingError::new(SERVICE_MISSING))
    }

    /// Paired and nearby devices with what can be done with each.
    ///
    /// # Errors
    /// BlueZ is not available.
    pub fn device_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        Ok(service
            .devices()
            .into_iter()
            .map(|device| {
                let act = |label: &str, run: fn(&dyn BluetoothService, &str) -> Res<String>| {
                    let (service, path) = (Rc::clone(&service), device.path.clone());
                    RowAction::new(label, move || run(service.as_ref(), &path))
                };
                let forget = || act("Forget", |s, p| s.forget(p)).destructive();
                let battery = device.battery.map_or_default(|b| format!(" · battery {b}%"));
                let (detail, actions) = if device.connected {
                    (format!("Connected{battery}"), vec![act("Disconnect", |s, p| s.disconnect(p)), forget()])
                } else if device.paired {
                    (format!("Paired{battery}"), vec![act("Connect", |s, p| s.connect(p)), forget()])
                } else {
                    ("Nearby".to_owned(), vec![act("Pair", |s, p| s.pair(p))])
                };
                Row::new(&device.name, &detail, actions, &format!("{}-symbolic", device.icon))
            })
            .collect())
    }

    /// Paired devices and whether they reconnect on their own.
    ///
    /// # Errors
    /// BlueZ is not available.
    pub fn trust_rows(&self) -> Res<Vec<Row>> {
        let service = self.service()?;
        Ok(service
            .devices()
            .into_iter()
            .filter(|d| d.paired)
            .map(|d| {
                let (service, path, trusted) = (Rc::clone(&service), d.path.clone(), d.trusted);
                let label = if trusted { "Don't trust" } else { "Trust" };
                let toggle = RowAction::new(label, move || set_trust(&service, &path, !trusted));
                Row::new(&d.name, if trusted { "Connects automatically" } else { "Asks first" }, vec![toggle], "")
            })
            .collect())
    }

    /// Profile (codec or headset mode) of each connected Bluetooth audio device.
    ///
    /// # Errors
    /// PipeWire cannot be read.
    pub fn audio_controls(&self) -> Res<Vec<Control>> {
        self.audio.as_ref().map_or_else(|| Ok(Vec::new()), |audio| audio.profile_controls(Some(true)))
    }

    /// Start or stop looking for devices.
    ///
    /// # Errors
    /// BlueZ refused, or is not available.
    pub fn toggle_scan(&self) -> Res<String> {
        let service = self.service()?;
        let scanning = service.scanning()?;
        service.scan(!scanning)?;
        Ok(if scanning { "Stopped looking" } else { "Looking for devices… put the device in pairing mode" }.to_owned())
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let p = || Rc::clone(self);
        let (on, switch, devices, scan) = (p(), p(), p(), p());
        vec![Section::new(
            "Bluetooth",
            vec![
                toggle(
                    "Bluetooth",
                    get(move || on.service()?.powered()),
                    set(move |v| switch.service()?.set_powered(v)),
                    "",
                ),
                rows("Devices", get(move || devices.device_rows()), "No devices; look for devices below", ""),
                action("Look for devices", get(move || scan.toggle_scan().map(Some)), "Press again to stop", false),
            ],
        )]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let p = || Rc::clone(self);
        let (visible, set_visible, name, rename, audio, trust) = (p(), p(), p(), p(), p(), p());
        vec![
            Section::new(
                "This computer",
                vec![
                    toggle(
                        "Visible to other devices",
                        get(move || visible.service()?.discoverable()),
                        set(move |v| set_visible.service()?.set_discoverable(v)),
                        "",
                    ),
                    text(
                        "Bluetooth name",
                        get(move || name.service()?.name()),
                        set(move |alias: String| rename.service()?.set_name(&alias)),
                        "",
                        "",
                    ),
                ],
            ),
            Section::new(
                "Audio",
                vec![group(
                    "Audio quality",
                    get(move || audio.audio_controls()),
                    "Connect headphones or a speaker to choose its codec or headset mode",
                    "Higher quality codecs, or headset mode to use the device's microphone",
                )],
            ),
            Section::new(
                "Trust",
                vec![rows(
                    "Paired devices",
                    get(move || trust.trust_rows()),
                    "No paired devices",
                    "Trusted devices connect without asking and reconnect on their own",
                )],
            ),
        ]
    }

    /// What the page shows when the service is not running.
    #[must_use]
    pub fn unavailable() -> Vec<Section> {
        vec![Section::new("Not available", vec![info("Status", get(|| Ok(SERVICE_MISSING.to_owned())))])]
    }

    /// The page (a notice when Bluetooth is not available).
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        if self.backend.is_none() {
            return PageSpec::basic_only("bluetooth", "Bluetooth", ICON, Self::unavailable);
        }
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new("bluetooth", "Bluetooth", ICON, move || basic.basic(), move || advanced.advanced())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::connected::backends::sound::Sound;
    use crate::settings::connected::fakes::{
        FakeBluetooth, FakeMeter, PHONE, Recorder, SPEAKER, WATCH, action_of, change, children, control, options_of,
        pipewire_dump, press, read, rows_of, run,
    };
    use crate::settings::connected::pages::sound::SOUND_SCHEMA;
    use crate::settings::interface::Interface;
    use crate::settings::structure;

    fn audio(recorder: &Recorder) -> (Rc<SoundPage>, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let sound = Sound::new(home.path(), recorder.runner());
        (SoundPage::new(sound, Interface::in_memory(SOUND_SCHEMA), Rc::new(FakeMeter::default())), home)
    }

    fn page(bluetooth: &Rc<FakeBluetooth>) -> Rc<BluetoothPage> {
        BluetoothPage::new(Some(Rc::clone(bluetooth) as Rc<dyn BluetoothService>), None)
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let recorder = Recorder::new(&pipewire_dump());
        let (sound, _home) = audio(&recorder);
        let bluetooth = Rc::new(FakeBluetooth::default());
        let full = BluetoothPage::new(Some(bluetooth as Rc<dyn BluetoothService>), Some(sound));
        assert_eq!(structure::render(&full.spec()), structure::golden("bluetooth"));
        assert_eq!(structure::render(&BluetoothPage::new(None, None).spec()), structure::golden("bluetooth-missing"));
    }

    #[test]
    fn each_device_offers_what_fits_its_state() {
        let bluetooth = Rc::new(FakeBluetooth::default());
        let spec = page(&bluetooth).spec();
        let devices = rows_of(&control(&spec, "Devices"));
        let found: Vec<(String, String, Vec<String>)> = devices
            .iter()
            .map(|r| (r.title.clone(), r.detail.clone(), r.actions.iter().map(|a| a.label.clone()).collect()))
            .collect();
        let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            found,
            [
                ("Speaker".into(), "Connected · battery 80%".into(), strings(&["Disconnect", "Forget"])),
                ("Phone".into(), "Paired".into(), strings(&["Connect", "Forget"])),
                ("Watch".into(), "Nearby".into(), strings(&["Pair"])),
            ]
        );
        assert_eq!(devices[0].icon, "audio-speakers-symbolic");
        assert!(action_of(&devices[1], "Forget").destructive);
        for (index, label) in [(0, "Disconnect"), (1, "Connect"), (2, "Pair"), (1, "Forget")] {
            let _ = run(&action_of(&devices[index], label), "");
        }
        let calls: Vec<(String, String)> =
            [("disconnect", SPEAKER), ("connect", PHONE), ("pair", WATCH), ("forget", PHONE)]
                .iter()
                .map(|(w, p)| ((*w).to_owned(), (*p).to_owned()))
                .collect();
        assert_eq!(*bluetooth.calls.borrow(), calls);
    }

    #[test]
    fn switches_name_and_scanning() {
        let bluetooth = Rc::new(FakeBluetooth::default());
        let spec = page(&bluetooth).spec();
        change(&control(&spec, "Bluetooth"), "false").unwrap();
        change(&control(&spec, "Visible to other devices"), "true").unwrap();
        change(&control(&spec, "Bluetooth name"), "desk").unwrap();
        assert_eq!(
            (bluetooth.on.get(), bluetooth.visible.get(), bluetooth.alias.borrow().as_str()),
            (false, true, "desk")
        );
        assert!(press(&control(&spec, "Look for devices")).unwrap().contains("Looking for devices"));
        assert!(bluetooth.looking.get());
        assert_eq!(press(&control(&spec, "Look for devices")), Ok("Stopped looking".to_owned()));
        assert!(!bluetooth.looking.get());
        assert_eq!(read(&control(&spec, "Bluetooth name")), Ok("desk".to_owned()));
    }

    #[test]
    fn trust_is_toggled_per_paired_device() {
        let bluetooth = Rc::new(FakeBluetooth::default());
        let spec = page(&bluetooth).spec();
        let trust = rows_of(&control(&spec, "Paired devices"));
        assert_eq!(trust.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Speaker", "Phone"]);
        assert_eq!(trust[0].detail, "Connects automatically");
        assert_eq!(run(&action_of(&trust[1], "Trust"), ""), "Trusted");
        assert_eq!(run(&action_of(&trust[0], "Don't trust"), ""), "No longer trusted");
        assert_eq!(*bluetooth.trusted.borrow(), [PHONE.to_owned()].into_iter().collect());
    }

    #[test]
    fn the_codec_of_connected_headphones_is_offered() {
        let recorder = Recorder::new(&pipewire_dump());
        let (sound, _home) = audio(&recorder);
        let bluetooth = Rc::new(FakeBluetooth::default());
        let with_audio = BluetoothPage::new(Some(Rc::clone(&bluetooth) as Rc<dyn BluetoothService>), Some(sound));
        let choices = children(&control(&with_audio.spec(), "Audio quality"));
        assert_eq!(choices.iter().map(Control::label).collect::<Vec<_>>(), ["Headphones profile"]);
        let options: Vec<(&str, &str)> = vec![
            ("0", "Off"),
            ("1", "High Fidelity (A2DP, SBC)"),
            ("2", "High Fidelity (A2DP, AAC)"),
            ("3", "Headset (HSP/HFP, mSBC)"),
        ];
        let expected: Vec<(String, String)> = options.iter().map(|(v, l)| ((*v).into(), (*l).into())).collect();
        assert_eq!(options_of(&choices[0]), expected);
        change(&choices[0], "3").unwrap();
        assert_eq!(recorder.calls(), [vec!["wpctl", "set-profile", "50", "3"]]);
        assert!(children(&control(&page(&bluetooth).spec(), "Audio quality")).is_empty());
    }

    #[test]
    fn without_the_service_the_page_says_so() {
        let page = BluetoothPage::new(None, None);
        let spec = page.spec();
        assert_eq!(read(&(spec.basic)()[0].controls[0]), Ok(SERVICE_MISSING.to_owned()));
        assert!((spec.advanced)().is_empty());
        assert_eq!(page.service().err(), Some(SettingError::new(SERVICE_MISSING)));
    }
}
