//! The sound flyout of the volume item, recreated from desktop-menus' audio-menu (`neodesk.bar.flyouts.sound`).
//!
//! ```text
//! VOLUME   sliders for the current output and microphone; they apply as you drag
//! OUTPUT   speakers, headphone jack, Bluetooth and USB outputs; choose one to make it the default
//! INPUT    microphones; choose one to make it the default
//! ACTIONS  mute or unmute the output and the microphone
//! ```
//!
//! The devices come from the bar's own PipeWire connection (`audio::Audio`) and changes go through it, so nothing is
//! started to open the flyout or to change a device; while it is open it follows the devices.

use std::cell::Cell;
use std::rc::Rc;

use super::frame::{Action, Anchor, Cells, Column, Control, Item, Menu, MenuSpec, Section, cells, label};
use crate::audio::{self, Audio, Device};

/// The flyout's layer namespace.
pub const NAME: &str = "audio-menu";
const TITLE: &str = "Sound";
const PLACEHOLDER: &str = "Search outputs & inputs";
/// The `MacBook`'s own audio (Apple T2).
const T2_AUDIO: &str = "pci-0000_01_00.3";
/// T2 nodes whose PipeWire names are generic.
const FRIENDLY: [(&str, &str, &str); 3] = [
    ("HiFi__Speaker__sink", "Speakers", "MacBook speakers"),
    ("HiFi__Headphones__sink", "Headphone jack", "MacBook headphone jack"),
    ("HiFi__Mic__source", "Microphone", "MacBook microphone"),
];
/// The table's columns.
pub const COLUMNS: [Column; 5] =
    [Column::dim("type"), Column::name("name"), Column::dim("detail"), Column::meter("volume"), Column::dim("status")];

fn out_headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Output"), ("detail", "Detail"), ("volume", "Volume"), ("status", "")])
}

fn in_headers() -> Cells {
    cells(&[("type", "Type"), ("name", "Input"), ("detail", "Detail"), ("volume", "Level"), ("status", "")])
}

fn or(first: &str, fallback: &str) -> String {
    if first.is_empty() { fallback.to_owned() } else { first.to_owned() }
}

/// (type, name, detail) for a device, in plain words.
#[must_use]
pub fn describe(device: &Device) -> (String, String, String) {
    let name = &device.name;
    let sink = device.media_class == audio::SINK;
    for (marker, kind, friendly) in FRIENDLY {
        if name.contains(T2_AUDIO) && name.contains(marker) {
            return (kind.to_owned(), friendly.to_owned(), String::new());
        }
    }
    if name.starts_with("bluez_") {
        let detail = if sink { device.codec.to_uppercase() } else { "Lowers sound quality".to_owned() };
        return ("Bluetooth".to_owned(), or(&device.description, "Bluetooth"), detail);
    }
    if device.bus == "usb" || name.contains(".usb-") {
        return ("USB".to_owned(), or(&device.nick, &or(&device.description, "USB audio")), String::new());
    }
    if name.to_lowercase().contains("hdmi") {
        return ("HDMI".to_owned(), or(&device.description, "HDMI"), String::new());
    }
    ((if sink { "Output" } else { "Input" }).to_owned(), or(&device.description, name), String::new())
}

fn level(device: &Device) -> (i64, bool) {
    device.volume.map_or((0, false), |v| (v.percent, v.muted))
}

/// The flyout's sections and sliders for the devices as they are now.
#[must_use]
pub fn build(output: &Rc<Audio>) -> (Vec<Section>, Vec<Control>) {
    let devices = output.devices.borrow().clone();
    let outputs: Vec<&Device> = devices.iter().filter(|d| d.media_class == audio::SINK).collect();
    let inputs: Vec<&Device> = devices.iter().filter(|d| d.media_class == audio::SOURCE).collect();
    let (out_default, in_default) = (output.default(audio::SINK), output.default(audio::SOURCE));
    let section = |title: &str, headers: Cells, group: &[&Device], default: Option<&Device>, empty: &str| -> Section {
        let mut part = Section::new(title, Some(headers));
        let default_name = default.map(|d| d.name.clone());
        let mut sorted: Vec<&&Device> = group.iter().collect();
        sorted.sort_by_key(|d| (Some(&d.name) != default_name.as_ref(), describe(d).1.to_lowercase()));
        for device in sorted {
            let (kind, name, detail) = describe(device);
            let (percent, muted) = level(device);
            let row = cells(&[
                ("type", &kind),
                ("name", &name),
                ("detail", &detail),
                ("volume", &format!("{percent}%")),
                ("status", if muted { "Muted" } else { "" }),
            ]);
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
            part.headers = None;
            part.items.push(Item::new(label(empty), None));
        }
        part
    };
    let mut sections = vec![
        section("OUTPUT", out_headers(), &outputs, out_default.as_ref(), "No outputs found"),
        section("INPUT", in_headers(), &inputs, in_default.as_ref(), "No microphones found"),
    ];
    let mut actions = Section::new("ACTIONS", None);
    let mut controls = Vec::new();
    for (default, noun) in [(out_default.as_ref(), "output"), (in_default.as_ref(), "microphone")] {
        let Some(default) = default else { continue };
        let (percent, muted) = level(default);
        let (target, id) = (Rc::clone(output), default.id);
        let mute: Action = Rc::new(move || target.set_muted(id, !muted));
        actions.items.push(
            Item::new(label(&format!("{} {noun}", if muted { "Unmute" } else { "Mute" })), Some(mute))
                .key(&format!("mute-{noun}")),
        );
        let setter = Rc::clone(output);
        controls.push(Control::new(
            if noun == "output" { "Output" } else { "Microphone" },
            percent,
            Rc::new(move |value| setter.set_volume(id, value)),
        ));
    }
    sections.push(actions);
    (sections, controls)
}

/// The sound flyout, following the devices while it is open.
pub struct SoundFlyout {
    output: Rc<Audio>,
    /// The menu.
    pub menu: Menu,
    listener: Cell<Option<u64>>,
}

impl SoundFlyout {
    /// The flyout for `output`'s devices, hanging from `anchor`.
    #[must_use]
    pub fn new(output: Rc<Audio>, anchor: Option<Anchor>) -> Rc<Self> {
        let (sections, controls) = build(&output);
        let mut spec = MenuSpec::new(TITLE, PLACEHOLDER, &COLUMNS, sections);
        spec.controls = controls;
        spec.controls_title = Some("VOLUME".to_owned());
        let flyout = Rc::new(Self { output, menu: Menu::new(NAME, anchor, spec), listener: Cell::new(None) });
        let weak = Rc::downgrade(&flyout);
        flyout.menu.flyout().on_close(Rc::new(move |action| {
            if let Some(flyout) = weak.upgrade()
                && let Some(key) = flyout.listener.take()
            {
                flyout.output.listeners.remove(key);
            }
            if let Some(action) = action {
                action();
            }
        }));
        flyout
    }

    /// Show it, and start following the devices.
    pub fn open(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let key = self.output.listeners.add(Rc::new(move || {
            if let Some(flyout) = weak.upgrade() {
                let (sections, controls) = build(&flyout.output);
                let values: Vec<i64> = controls.iter().map(|c| c.value).collect();
                flyout.menu.update(&sections, &values, None);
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
