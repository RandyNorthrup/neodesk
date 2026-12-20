// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Sound devices, their volumes and the defaults, through WirePlumber in this process (what `wpctl` itself uses)
//! (`neodesk.bar.audio`).
//!
//! WirePlumber is reached through its GObject API, with bindings gir generated from WirePlumber's own GIR file
//! (crates/wp and crates/wp-sys): the same library, objects, plugins and signals the Python bar used through
//! PyGObject, so the behaviour is WirePlumber's own in both.
//!
//! No helper program runs: an object manager follows PipeWire's outputs and inputs, and WirePlumber's default-nodes and
//! mixer plugins say when a default or a volume changes; everything is read from them directly. Volumes are on the
//! cubic scale `wpctl` and Waybar's pulseaudio module show (100 % is the device's nominal level). When PipeWire goes
//! away (it restarts with an update), the connection is made again a moment later.
//!
//! PipeWire reports a change a few milliseconds after it is made. A change asked for here counts as the device's level
//! until PipeWire reports it ([`Audio::level`]), so a relative change made sooner (a volume key held down) starts where
//! the previous one ends instead of from the level before it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Once;
use std::time::Duration;

use glib::prelude::*;
use wp::prelude::{PipewireObjectExt, ProxyExt};

use crate::listeners::Listeners;
use crate::log;

const MODULES: [&str; 2] = ["libwireplumber-module-default-nodes-api", "libwireplumber-module-mixer-api"];
const DEFAULTS: &str = "default-nodes-api";
const MIXER: &str = "mixer-api";
/// Outputs.
pub const SINK: &str = "Audio/Sink";
/// Inputs.
pub const SOURCE: &str = "Audio/Source";
/// Running application playback streams (for per-app volume mixing).
pub const STREAM_OUTPUT: &str = "Stream/Output/Audio";
/// The mixer's "scale" property: 0 linear, 1 cubic (what wpctl and pulseaudio show).
const CUBIC: i32 = 1;
/// `SPA_ID_INVALID`: there is no such default.
pub const NO_NODE: u32 = u32::MAX;
const RETRY: Duration = Duration::from_secs(2);
const PERCENT: f64 = 100.0;
/// PipeWire keeps channel volumes as 32-bit floats: a volume it reports back is this close to the one that was set.
const VOLUME_TOLERANCE: f64 = 1e-4;

/// The default output's volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeState {
    /// Percent, on the cubic scale.
    pub percent: i64,
    /// Whether it is muted.
    pub muted: bool,
}

/// A device's volume on the cubic scale (1.0 = 100 %) and whether it is muted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// The volume.
    pub volume: f64,
    /// Whether it is muted.
    pub muted: bool,
}

impl Level {
    /// The same level, as PipeWire stores it.
    #[must_use]
    pub fn matches(&self, other: &Level) -> bool {
        self.muted == other.muted && (self.volume - other.volume).abs() < VOLUME_TOLERANCE
    }
}

/// An output (`Audio/Sink`) or an input (`Audio/Source`) and its volume, as the sound flyout shows them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Device {
    /// The node's id.
    pub id: u32,
    /// Audio/Sink or Audio/Source.
    pub media_class: String,
    /// node.name: stable across restarts, what the default is remembered by.
    pub name: String,
    /// node.description.
    pub description: String,
    /// node.nick.
    pub nick: String,
    /// device.bus.
    pub bus: String,
    /// A Bluetooth output's codec (api.bluez5.codec).
    pub codec: String,
    /// Its volume as `wpctl get-volume` prints it.
    pub volume: Option<VolumeState>,
    /// Running or idle (not suspended): what Waybar calls a running sink.
    pub playing: bool,
}

/// The output the bar shows, as Waybar chose it: the default while it plays (running or idle), else the first output
/// that plays, else the default.
#[must_use]
pub fn shown_sink(default: u32, devices: &[&Device]) -> u32 {
    let sinks: Vec<&&Device> = devices.iter().filter(|d| d.media_class == SINK).collect();
    if sinks.iter().any(|d| d.id == default && d.playing) {
        return default;
    }
    sinks.iter().find(|d| d.playing).map_or(default, |d| d.id)
}

/// The mixer's answer (`a{sv}` with "volume" and "mute"), or None without an answer.
#[must_use]
pub fn level_of(volume: Option<&glib::Variant>) -> Option<Level> {
    let dict = glib::VariantDict::new(volume);
    let level = dict.lookup_value("volume", None)?.get::<f64>()?;
    let muted = dict.lookup_value("mute", None).and_then(|v| v.get::<bool>()).unwrap_or(false);
    Some(Level { volume: level, muted })
}

/// Python's `round` of a percentage (halves to even).
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
fn round_percent(value: f64) -> i64 {
    value.round_ties_even() as i64
}

/// A volume as `wpctl get-volume` prints it (two decimals), in percent.
#[must_use]
pub fn percent_of(volume: f64) -> i64 {
    let shown: f64 = format!("{volume:.2}").parse().unwrap_or(volume);
    round_percent(shown * PERCENT)
}

/// The mixer's answer as the bar shows it, or None without an answer.
#[must_use]
pub fn state_of(volume: Option<&glib::Variant>) -> Option<VolumeState> {
    level_of(volume).map(|level| VolumeState { percent: round_percent(level.volume * PERCENT), muted: level.muted })
}

/// The mixer's answer as `wpctl get-volume` prints it (two decimals), which the sound flyout showed.
#[must_use]
pub fn device_volume(volume: Option<&glib::Variant>) -> Option<VolumeState> {
    level_of(volume).map(|level| VolumeState { percent: percent_of(level.volume), muted: level.muted })
}

/// Set WirePlumber up, once per process: only PipeWire and its types (the rest would take over logging).
fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(|| wp::init(wp::InitFlags::PIPEWIRE | wp::InitFlags::SPA_TYPES));
}

/// The connection's properties: no realtime module.
///
/// PipeWire's client config loads libpipewire-module-rt, which sets the process's `RLIMIT_RTTIME` to 0 (`RTKit`'s
/// condition). Every program the bar starts inherits that limit, and the first one that asks for realtime scheduling
/// is killed outright. Reading a volume needs no realtime.
fn client_properties() -> wp::Properties {
    let properties = wp::Properties::new_empty();
    properties.set("module.rt", Some("false"));
    properties
}

/// Told None once PipeWire has a change, or why it may not have it.
pub type Sent = Box<dyn FnOnce(Option<String>)>;

/// The outputs, inputs, defaults and volumes, kept current; every listener runs whenever any of them changes.
pub struct Audio {
    /// The bar, and an open sound flyout.
    pub listeners: Listeners,
    /// The default output's volume (what the bar shows).
    pub state: Cell<Option<VolumeState>>,
    /// The output shown.
    pub sink: Cell<u32>,
    /// The devices, by node id, in WirePlumber's order.
    pub devices: RefCell<Vec<Device>>,
    followed: RefCell<HashSet<u32>>,
    /// The default output and input.
    pub defaults: RefCell<HashMap<&'static str, u32>>,
    core: RefCell<Option<wp::Core>>,
    nodes: RefCell<Option<wp::ObjectManager>>,
    plugin_defaults: RefCell<Option<wp::Plugin>>,
    mixer: RefCell<Option<wp::Plugin>>,
    retry: RefCell<Option<glib::SourceId>>,
    /// Changes made here that PipeWire has not reported yet, by device.
    asked: RefCell<HashMap<u32, Level>>,
}

impl Audio {
    /// Connect to PipeWire (from the main loop) and start following the devices; `changed` is the first listener.
    #[must_use]
    pub fn new(changed: Rc<dyn Fn()>) -> Rc<Self> {
        init();
        let audio: Rc<Self> = Rc::new(Self {
            listeners: Listeners::default(),
            state: Cell::new(None),
            sink: Cell::new(NO_NODE),
            devices: RefCell::new(Vec::new()),
            followed: RefCell::new(HashSet::new()),
            defaults: RefCell::new(HashMap::from([(SINK, NO_NODE), (SOURCE, NO_NODE)])),
            core: RefCell::new(None),
            nodes: RefCell::new(None),
            plugin_defaults: RefCell::new(None),
            mixer: RefCell::new(None),
            retry: RefCell::new(None),
            asked: RefCell::new(HashMap::new()),
        });
        audio.listeners.add(changed);
        // From the main loop, not here: listeners must never be called while their owner is still being built.
        let weak = Rc::downgrade(&audio);
        glib::idle_add_local_once(move || {
            if let Some(audio) = weak.upgrade() {
                Audio::connect(&audio);
            }
        });
        audio
    }

    fn connect(this: &Rc<Self>) {
        let core = wp::Core::new(Some(client_properties()));
        this.core.replace(Some(core.clone()));
        this.plugin_defaults.replace(None);
        this.mixer.replace(None);
        // The plugins once connected: loading one waits for a connection, and holds its core until it has one. Asked
        // before a connection that never came, it kept every failed core (and its open files) of every retry.
        let weak = Rc::downgrade(this);
        core.connect_connected(move |core| {
            if let Some(audio) = weak.upgrade()
                && audio.core.borrow().as_ref() == Some(core)
            {
                Audio::load_plugins(&audio, core);
            }
        });
        let nodes = wp::ObjectManager::new();
        let interest = wp::ObjectInterest::new_type(wp::Node::static_type());
        interest.add_constraint(
            wp::ConstraintType::PwGlobalProperty,
            "media.class",
            wp::ConstraintVerb::Matches,
            Some(&"Audio/S*".to_variant()),
        );
        nodes.add_interest_full(interest);
        let stream_interest = wp::ObjectInterest::new_type(wp::Node::static_type());
        stream_interest.add_constraint(
            wp::ConstraintType::PwGlobalProperty,
            "media.class",
            wp::ConstraintVerb::Equals,
            Some(&STREAM_OUTPUT.to_variant()),
        );
        nodes.add_interest_full(stream_interest);
        nodes.request_object_features(
            wp::Node::static_type(),
            (wp::ProxyFeatures::PROXY_FEATURE_BOUND | wp::ProxyFeatures::PIPEWIRE_OBJECT_FEATURE_INFO).bits(),
        );
        let weak = Rc::downgrade(this);
        nodes.connect_objects_changed(move |_| {
            if let Some(audio) = weak.upgrade() {
                Audio::read(&audio);
            }
        });
        this.nodes.replace(Some(nodes.clone()));
        core.install_object_manager(&nodes);
        let weak = Rc::downgrade(this);
        core.connect_disconnected(move |core| {
            if let Some(audio) = weak.upgrade() {
                Audio::lost(&audio, core);
            }
        });
        if !core.connect() {
            Audio::lost(this, &core);
        }
    }

    fn load_plugins(this: &Rc<Self>, core: &wp::Core) {
        let loaded = Rc::new(Cell::new(0));
        for name in MODULES {
            let (weak, loaded, source) = (Rc::downgrade(this), Rc::clone(&loaded), core.clone());
            core.load_component(name, "module", move |result| {
                if let Err(err) = result {
                    log::warn(&format!("audio: WirePlumber could not load {name}: {}", err.message()));
                    return;
                }
                loaded.set(loaded.get() + 1);
                if let Some(audio) = weak.upgrade()
                    && loaded.get() == MODULES.len()
                    && audio.core.borrow().as_ref() == Some(&source)
                {
                    Audio::ready(&audio, &source);
                }
            });
        }
    }

    fn ready(this: &Rc<Self>, core: &wp::Core) {
        let (Some(defaults), Some(mixer)) = (wp::Plugin::find(core, DEFAULTS), wp::Plugin::find(core, MIXER)) else {
            log::warn("audio: WirePlumber's default-nodes or mixer plugin is missing");
            return;
        };
        if let Some(pspec) = mixer.find_property("scale")
            && let Some(class) = glib::EnumClass::with_type(pspec.value_type())
            && let Some(value) = class.to_value(CUBIC)
        {
            mixer.set_property_from_value("scale", &value);
        }
        let weak = Rc::downgrade(this);
        defaults.connect_local("changed", false, move |_| {
            if let Some(audio) = weak.upgrade() {
                Audio::read(&audio);
            }
            None
        });
        let weak = Rc::downgrade(this);
        mixer.connect_local("changed", false, move |args| {
            let node = args.get(1).and_then(|v| v.get::<u32>().ok());
            if let (Some(audio), Some(node)) = (weak.upgrade(), node) {
                audio.mixer_changed(node);
            }
            None
        });
        this.plugin_defaults.replace(Some(defaults));
        this.mixer.replace(Some(mixer));
        Audio::read(this);
    }

    fn mixer_changed(&self, node: u32) {
        if self.mixer.borrow().is_none() {
            return;
        }
        let Some(device) = self.device(node) else { return };
        let answer = self.volume(node);
        let reported = level_of(answer.as_ref());
        let asked = self.asked.borrow().get(&node).copied();
        let landed = matches!((asked, reported), (Some(a), Some(r)) if a.matches(&r));
        if landed {
            self.asked.borrow_mut().remove(&node);
        }
        let volume = device_volume(answer.as_ref());
        if volume != device.volume || landed {
            if let Some(held) = self.devices.borrow_mut().iter_mut().find(|d| d.id == node) {
                held.volume = volume;
            }
            self.publish();
        }
    }

    fn volume(&self, node: u32) -> Option<glib::Variant> {
        let mixer = self.mixer.borrow().clone()?;
        mixer.emit_by_name::<Option<glib::Variant>>("get-volume", &[&node])
    }

    /// The device with node id `id`.
    #[must_use]
    pub fn device(&self, id: u32) -> Option<Device> {
        self.devices.borrow().iter().find(|d| d.id == id).cloned()
    }

    /// Read the devices, their volumes and the defaults (cheap: WirePlumber already holds them).
    fn read(this: &Rc<Self>) {
        let objects = this.nodes.borrow().as_ref().map_or_default(wp::ObjectManager::objects);
        let mut devices: Vec<Device> = Vec::new();
        for object in objects {
            let Ok(node) = object.downcast::<wp::Node>() else { continue };
            let Some(device) = this.read_device(&node) else { continue };
            if this.followed.borrow_mut().insert(device.id) {
                // a sink starting or stopping can change which one is shown
                let weak = Rc::downgrade(this);
                node.connect_state_changed(move |_, _, _| {
                    if let Some(audio) = weak.upgrade() {
                        Audio::read(&audio);
                    }
                });
            }
            match devices.iter_mut().find(|d| d.id == device.id) {
                Some(held) => *held = device, // a dict keeps a key where it first was
                None => devices.push(device),
            }
        }
        this.asked.borrow_mut().retain(|node, _| devices.iter().any(|d| d.id == *node));
        this.devices.replace(devices);
        let plugin = this.plugin_defaults.borrow().clone();
        for kind in [SINK, SOURCE] {
            let answer = plugin.as_ref().map_or(NO_NODE, |p| p.emit_by_name::<u32>("get-default-node", &[&kind]));
            this.defaults.borrow_mut().insert(kind, answer);
        }
        this.publish();
    }

    fn read_device(&self, node: &wp::Node) -> Option<Device> {
        let props = node.properties()?;
        let get = |key: &str| props.get(key).map_or_default(|v| v.to_string());
        let media_class = get("media.class");
        if media_class != SINK && media_class != SOURCE && media_class != STREAM_OUTPUT {
            return None; // Audio/Sink/Internal and the like are not devices to choose
        }
        let id = node.bound_id();
        let state: wp::NodeState = ObjectExt::property(node, "state"); // wp_node_get_state, without its error text (NULL here)
        let description = if media_class == STREAM_OUTPUT {
            let app = get("application.name");
            if app.is_empty() {
                let desc = get("node.description");
                if desc.is_empty() { get("node.name") } else { desc }
            } else {
                app
            }
        } else {
            get("node.description")
        };
        Some(Device {
            id,
            media_class,
            name: get("node.name"),
            description,
            nick: get("node.nick"),
            bus: get("device.bus"),
            codec: get("api.bluez5.codec"),
            volume: device_volume(self.volume(id).as_ref()),
            playing: matches!(state, wp::NodeState::Running | wp::NodeState::Idle),
        })
    }

    /// Work out the bar's state and tell every listener (they are told on every change: the flyout needs them all).
    fn publish(&self) {
        let default = self.defaults.borrow().get(SINK).copied().unwrap_or(NO_NODE);
        let sink = {
            let devices = self.devices.borrow();
            shown_sink(default, &devices.iter().collect::<Vec<_>>())
        };
        self.sink.set(sink);
        let state = if self.device(sink).is_some() { state_of(self.volume(sink).as_ref()) } else { None };
        self.state.set(state);
        self.listeners.notify();
    }

    /// The default output (`SINK`) or input (`SOURCE`).
    #[must_use]
    pub fn default(&self, media_class: &str) -> Option<Device> {
        let id = self.defaults.borrow().get(media_class).copied().unwrap_or(NO_NODE);
        self.device(id)
    }

    fn lost(this: &Rc<Self>, core: &wp::Core) {
        if this.core.borrow().as_ref() != Some(core) {
            return;
        }
        this.plugin_defaults.replace(None);
        this.mixer.replace(None);
        this.nodes.replace(None);
        this.devices.replace(Vec::new());
        this.followed.borrow_mut().clear(); // a new PipeWire numbers its nodes afresh
        this.asked.borrow_mut().clear();
        this.defaults.replace(HashMap::from([(SINK, NO_NODE), (SOURCE, NO_NODE)]));
        this.publish();
        if this.retry.borrow().is_none() {
            let weak: Weak<Self> = Rc::downgrade(this);
            let source = glib::timeout_add_local_once(RETRY, move || {
                if let Some(audio) = weak.upgrade() {
                    audio.retry.replace(None);
                    Audio::connect(&audio);
                }
            });
            this.retry.replace(Some(source));
        }
    }

    /// A device's volume and mute, counting a change asked for here that PipeWire has not reported yet.
    #[must_use]
    pub fn level(&self, device: u32) -> Option<Level> {
        self.device(device)?;
        if let Some(asked) = self.asked.borrow().get(&device) {
            return Some(*asked);
        }
        level_of(self.volume(device).as_ref())
    }

    /// Set a device's volume (cubic scale, as shown) and/or mute it; returns the level asked for.
    ///
    /// None: there is no such device, or no connection to PipeWire, and nothing was changed. Only what differs is
    /// sent (a volume sets every channel to it, so an unchanged volume is left alone to keep the balance). `sent` is
    /// told once PipeWire has received the change (None) or that the connection went first (why).
    pub fn change(&self, device: u32, volume: Option<f64>, muted: Option<bool>, sent: Option<Sent>) -> Option<Level> {
        let current = self.level(device)?;
        let mixer = self.mixer.borrow().clone()?;
        let core = self.core.borrow().clone()?;
        let wanted =
            Level { volume: volume.map_or(current.volume, |v| v.max(0.0)), muted: muted.unwrap_or(current.muted) };
        let values = glib::VariantDict::new(None);
        if (wanted.volume - current.volume).abs() >= VOLUME_TOLERANCE {
            values.insert_value("volume", &wanted.volume.to_variant());
        }
        if wanted.muted != current.muted {
            values.insert_value("mute", &wanted.muted.to_variant());
        }
        let values = values.end();
        if values.n_children() > 0 {
            self.asked.borrow_mut().insert(device, wanted);
            let _accepted: bool = mixer.emit_by_name("set-volume", &[&device, &values]);
        }
        if let Some(sent) = sent {
            core.sync(gio::Cancellable::NONE, move |result| sent(result.err().map(|err| err.message().to_owned())));
        }
        Some(wanted)
    }

    /// Set a device's volume in percent (cubic scale, as shown).
    pub fn set_volume(&self, device: u32, percent: i64) {
        #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
        self.change(device, Some(percent.max(0) as f64 / PERCENT), None, None);
    }

    /// Mute or unmute a device.
    pub fn set_muted(&self, device: u32, muted: bool) {
        self.change(device, None, Some(muted), None);
    }

    /// Make a device the default output or input (remembered by name, as `wpctl set-default` does).
    pub fn set_default(&self, device: u32) {
        let (Some(plugin), Some(chosen)) = (self.plugin_defaults.borrow().clone(), self.device(device)) else {
            return;
        };
        let _accepted: bool =
            plugin.emit_by_name("set-default-configured-node-name", &[&chosen.media_class, &chosen.name]);
    }
}

// Naming ------------------------------------------------------------------------------------------------------

/// The `MacBook`'s own audio (Apple T2).
const T2_AUDIO: &str = "pci-0000_01_00.3";
/// T2 nodes whose PipeWire names are generic.
const FRIENDLY: [(&str, &str, &str); 3] = [
    ("HiFi__Speaker__sink", "Speakers", "MacBook Speakers"),
    ("HiFi__Headphones__sink", "Headphone Jack", "MacBook Headphone Jack"),
    ("HiFi__Mic__source", "Microphone", "MacBook Microphone"),
];
fn or(first: &str, fallback: &str) -> String {
    let chosen = if first.is_empty() { fallback } else { first };
    if chosen.contains('_') || !chosen.chars().any(char::is_uppercase) {
        neodesk_core::text::format_device_name(chosen)
    } else {
        chosen.to_owned()
    }
}

/// (type, name, detail) for a device, in plain words.
#[must_use]
pub fn describe(device: &Device) -> (String, String, String) {
    let name = &device.name;
    let sink = device.media_class == SINK;
    for (marker, kind, friendly) in FRIENDLY {
        if name.contains(T2_AUDIO) && name.contains(marker) {
            return (kind.to_owned(), friendly.to_owned(), String::new());
        }
    }
    if name.starts_with("bluez_") {
        let detail = if sink { device.codec.to_uppercase() } else { "Lowers Sound Quality".to_owned() };
        return ("Bluetooth".to_owned(), or(&device.description, "Bluetooth"), detail);
    }
    if device.bus == "usb" || name.contains(".usb-") {
        return ("USB".to_owned(), or(&device.nick, &or(&device.description, "USB Audio")), String::new());
    }
    if name.to_lowercase().contains("hdmi") {
        return ("HDMI".to_owned(), or(&device.description, "HDMI"), String::new());
    }
    ((if sink { "Output" } else { "Input" }).to_owned(), or(&device.description, name), String::new())
}

/// One selectable Bluetooth audio codec / profile reported by PipeWire (`pactl list cards`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothCodecOption {
    /// `PulseAudio` / PipeWire card name (`bluez_card.AA_BB_CC_DD_EE_FF`).
    pub card_name: String,
    /// Human-readable device name (`Sony WH-1000XM5`).
    pub device_name: String,
    /// PipeWire card profile key (`a2dp-sink-ldac`, `a2dp-sink-aac`, `headset-head-unit-msbc`, …).
    pub profile_name: String,
    /// Friendly codec title (`LDAC`, `aptX HD`, `AAC`, `SBC-XQ`, `Headset Mic (mSBC)`).
    pub label: String,
    /// Short quality/use-case subtitle (`Hi-Res Audio`, `Low Latency`, `Hands-Free Call`, …).
    pub quality: &'static str,
    /// Whether this profile is currently active on the card.
    pub active: bool,
}

/// Map a PipeWire/BlueZ5 card profile key to `(codec_label, quality_hint)`.
#[must_use]
pub fn friendly_bt_codec(profile_name: &str) -> Option<(&'static str, &'static str)> {
    match profile_name {
        "a2dp-sink-ldac" => Some(("LDAC", "Hi-Res Audio")),
        "a2dp-sink-aptx_hd" => Some(("aptX HD", "Hi-Res Audio")),
        "a2dp-sink-aptx" => Some(("aptX", "Low Latency")),
        "a2dp-sink-aptx_ll" | "a2dp-sink-aptx_ll_duplex" => Some(("aptX LL", "Ultra-Low Latency")),
        "a2dp-sink-aac" => Some(("AAC", "High Quality")),
        "a2dp-sink-sbc_xq" => Some(("SBC-XQ", "High Bitrate")),
        "a2dp-sink" | "a2dp-sink-sbc" => Some(("SBC", "Standard Audio")),
        "headset-head-unit-msbc" | "headset-head-unit" => Some(("Headset Mic (mSBC)", "Hands-Free Call")),
        "headset-head-unit-cvsd" => Some(("Headset Mic (CVSD)", "Voice Call")),
        _ => None,
    }
}

/// Parse `pactl list cards` stdout and extract every selectable Bluetooth audio codec profile.
#[must_use]
pub fn parse_bluetooth_card_codecs(stdout: &str) -> Vec<BluetoothCodecOption> {
    let mut results = Vec::new();
    let mut card_name = String::new();
    let mut device_name = String::new();
    let mut active_profile = String::new();
    let mut profiles: Vec<(String, String, &'static str)> = Vec::new();
    let mut in_profiles = false;

    let flush = |card: &str,
                 dev: &str,
                 active: &str,
                 profs: &[(String, String, &'static str)],
                 out: &mut Vec<BluetoothCodecOption>| {
        if !card.starts_with("bluez_card.") || profs.is_empty() {
            return;
        }
        let clean_dev =
            if dev.is_empty() { "Bluetooth Audio".to_owned() } else { neodesk_core::text::format_device_name(dev) };
        for (prof, label, quality) in profs {
            out.push(BluetoothCodecOption {
                card_name: card.to_owned(),
                device_name: clean_dev.clone(),
                profile_name: prof.clone(),
                label: label.clone(),
                quality,
                active: prof == active,
            });
        }
    };

    for raw in stdout.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("Card #") {
            flush(&card_name, &device_name, &active_profile, &profiles, &mut results);
            card_name.clear();
            device_name.clear();
            active_profile.clear();
            profiles.clear();
            in_profiles = false;
            continue;
        }
        if let Some(name) = trimmed.strip_prefix("Name:") {
            name.trim().clone_into(&mut card_name);
            in_profiles = false;
            continue;
        }
        if trimmed == "Profiles:" {
            in_profiles = true;
            continue;
        }
        if let Some(active) = trimmed.strip_prefix("Active Profile:") {
            active.trim().clone_into(&mut active_profile);
            in_profiles = false;
            continue;
        }
        if trimmed == "Ports:" || trimmed == "Properties:" {
            in_profiles = false;
            continue;
        }
        if in_profiles {
            if trimmed.contains("available: no") {
                continue;
            }
            if let Some((key, _rest)) = trimmed.split_once(':') {
                let key = key.trim();
                if let Some((label, quality)) = friendly_bt_codec(key)
                    && !profiles.iter().any(|(p, _, _)| p == key)
                {
                    profiles.push((key.to_owned(), label.to_owned(), quality));
                }
            }
        } else if device_name.is_empty()
            && (trimmed.starts_with("device.description =") || trimmed.starts_with("device.alias ="))
            && let Some((_, val)) = trimmed.split_once('=')
        {
            val.trim().trim_matches('"').clone_into(&mut device_name);
        }
    }
    flush(&card_name, &device_name, &active_profile, &profiles, &mut results);
    results
}

/// Query currently connected Bluetooth audio devices and their selectable codecs via `pactl list cards`.
#[must_use]
pub fn list_bluetooth_codecs() -> Vec<BluetoothCodecOption> {
    let Ok(out) = std::process::Command::new("/usr/bin/pactl").args(["list", "cards"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_bluetooth_card_codecs(&String::from_utf8_lossy(&out.stdout))
}

/// Switch a connected Bluetooth audio card (`bluez_card.*`) to `profile_name` (`a2dp-sink-ldac`, etc.).
///
/// # Errors
/// Returns an error if the card/profile name is invalid or `pactl set-card-profile` fails.
pub fn set_bluetooth_codec(card_name: &str, profile_name: &str) -> Result<(), String> {
    let valid_token = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && !s.starts_with('-')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
    };
    if !card_name.starts_with("bluez_card.") || !valid_token(card_name) || !valid_token(profile_name) {
        return Err(format!("invalid Bluetooth card/profile '{card_name}' / '{profile_name}'"));
    }
    let out = std::process::Command::new("/usr/bin/pactl")
        .args(["set-card-profile", card_name, profile_name])
        .output()
        .map_err(|err| format!("could not run pactl: {err}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "pactl set-card-profile failed".to_owned() } else { msg });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: u32, class: &str, playing: bool) -> Device {
        Device { id, media_class: class.to_owned(), playing, ..Device::default() }
    }

    #[test]
    fn the_shown_sink_is_the_default_while_it_plays_else_the_first_that_plays() {
        let (a, b, mic) = (device(1, SINK, false), device(2, SINK, true), device(3, SOURCE, true));
        assert_eq!(shown_sink(1, &[&a, &b, &mic]), 2);
        let a_playing = device(1, SINK, true);
        assert_eq!(shown_sink(1, &[&a_playing, &b]), 1);
        assert_eq!(shown_sink(9, &[&device(1, SINK, false)]), 9);
    }

    #[test]
    fn volumes_read_as_wpctl_prints_them() {
        let answer = glib::VariantDict::new(None);
        answer.insert_value("volume", &0.405_f64.to_variant());
        answer.insert_value("mute", &true.to_variant());
        let answer = answer.end();
        assert_eq!(device_volume(Some(&answer)), Some(VolumeState { percent: 41, muted: true })); // "0.41"
        assert_eq!(state_of(Some(&answer)), Some(VolumeState { percent: 40, muted: true }));
        assert_eq!(percent_of(0.125), 12);
        assert_eq!(level_of(None), None);
    }

    #[test]
    fn describe_normalizes_driver_slugs_and_lowercase_names_while_preserving_mixed_case() {
        let t2 = Device {
            name: format!("alsa_output.{T2_AUDIO}.HiFi__Speaker__sink"),
            media_class: SINK.to_owned(),
            ..Device::default()
        };
        assert_eq!(describe(&t2), ("Speakers".to_owned(), "MacBook Speakers".to_owned(), String::new()));

        let slug = Device {
            name: "usb_dac".to_owned(),
            description: "scarlett_2i2_usb".to_owned(),
            bus: "usb".to_owned(),
            media_class: SINK.to_owned(),
            ..Device::default()
        };
        assert_eq!(describe(&slug), ("USB".to_owned(), "Scarlett 2i2 USB".to_owned(), String::new()));

        let lower = Device {
            name: "bluez_output.1".to_owned(),
            description: "airpods pro".to_owned(),
            codec: "aac".to_owned(),
            media_class: SINK.to_owned(),
            ..Device::default()
        };
        assert_eq!(describe(&lower), ("Bluetooth".to_owned(), "AirPods Pro".to_owned(), "AAC".to_owned()));

        let mixed = Device {
            name: "test-sink".to_owned(),
            description: "Test sink".to_owned(),
            media_class: SINK.to_owned(),
            ..Device::default()
        };
        assert_eq!(describe(&mixed), ("Output".to_owned(), "Test sink".to_owned(), String::new()));
    }

    #[test]
    fn parses_bluetooth_card_codecs_from_pactl_output() {
        let sample = "\
Card #12
\tName: bluez_card.11_22_33_44_55_66
\tProperties:
\t\tdevice.description = \"Sony WH-1000XM5\"
\tProfiles:
\t\ta2dp-sink-ldac: High Fidelity Playback (A2DP Sink, codec LDAC) (sinks: 1, sources: 0, priority: 20, available: yes)
\t\ta2dp-sink-aac: High Fidelity Playback (A2DP Sink, codec AAC) (sinks: 1, sources: 0, priority: 18, available: yes)
\t\ta2dp-sink-aptx: High Fidelity Playback (A2DP Sink, codec aptX) (sinks: 1, sources: 0, priority: 17, available: no)
\t\theadset-head-unit-msbc: Headset Head Unit (HSP/HFP, codec mSBC) (sinks: 1, sources: 1, priority: 2, available: yes)
\tActive Profile: a2dp-sink-ldac
Card #13
\tName: alsa_card.pci-0000_00_1f.3
\tProfiles:
\t\toutput:analog-stereo: Analog Stereo (available: yes)
\tActive Profile: output:analog-stereo
";
        let codecs = parse_bluetooth_card_codecs(sample);
        assert_eq!(codecs.len(), 3);
        assert_eq!(codecs[0].device_name, "Sony WH-1000XM5");
        assert_eq!(codecs[0].label, "LDAC");
        assert!(codecs[0].active);
        assert_eq!(codecs[1].label, "AAC");
        assert!(!codecs[1].active);
        assert_eq!(codecs[2].label, "Headset Mic (mSBC)");
    }
}
