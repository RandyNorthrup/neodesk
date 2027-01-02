// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The battery flyout's sources: UPower and power-profiles-daemon, without starting any program
//! (`neodesk.bar.power`).
//!
//! [`Power`] follows UPower's battery and power-profiles-daemon by signal, so the flyout opens with what is current and
//! changes while it is open. Keep awake is [`neodesk_services::keep_awake`], which Settings' Power page uses too.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use neodesk_core::battery::{self, BatteryKind, BatterySnapshot};
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use crate::dbus::{self, Props, Subscription};
use crate::sources::Listeners;

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

const UPOWER_TYPE_BATTERY: i64 = 2;
const UPOWER_STATE_CHARGING: i64 = 1;
const UPOWER_STATE_DISCHARGING: i64 = 2;
const UPOWER_STATE_FULL: i64 = 4;
const UPOWER_STATE_PENDING_CHARGE: i64 = 5;
const UPOWER_STATE_PENDING_DISCHARGE: i64 = 6;
const FULL_PERCENT: f64 = 100.0;
const SECONDS_PER_HOUR: f64 = 3600.0;

/// A wireless peripheral battery reported by UPower (mouse, keyboard, headset, controller, stylus).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeripheralBattery {
    /// UPower D-Bus object path.
    pub path: String,
    /// Human-readable device model/name.
    pub name: String,
    /// Peripheral kind (`Headset`, `Mouse`, `Keyboard`, `Controller`, `Stylus`, …).
    pub kind: &'static str,
    /// Current battery percentage (`0..=100`).
    pub percentage: i64,
    /// Whether the peripheral is actively charging.
    pub charging: bool,
}

/// Map `UPower` `Type` enum integer to a user-friendly peripheral label.
#[must_use]
pub const fn upower_peripheral_kind(device_type: i64) -> &'static str {
    match device_type {
        5 => "Mouse",
        6 => "Keyboard",
        7 => "PDA",
        8 => "Phone",
        9 => "Media Player",
        10 => "Tablet",
        12 => "Controller",
        13 => "Stylus",
        14 => "Touchpad",
        15 => "Bluetooth",
        16 => "Speakers",
        17 => "Headset",
        18 => "Headphones",
        19 => "Audio Device",
        _ => "Peripheral",
    }
}

/// Extract a [`PeripheralBattery`] from a UPower device's property map, returning `None` for mains/system batteries.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn parse_peripheral_battery(path: &str, props: &Props) -> Option<PeripheralBattery> {
    if path.ends_with("/DisplayDevice") || dbus::boolean(props, "PowerSupply") {
        return None;
    }
    if !dbus::boolean(props, "IsPresent") {
        return None;
    }
    let dev_type = dbus::integer(props, "Type").unwrap_or(0);
    if matches!(dev_type, 0..=2) {
        return None;
    }
    let pct = props
        .get("Percentage")
        .and_then(|v| match **v {
            Variant::F64(f) => Some(f.round_ties_even() as i64),
            _ => dbus::value_integer(v),
        })?
        .clamp(0, 100);
    let model = dbus::string(props, "Model");
    let vendor = dbus::string(props, "Vendor");
    let raw_name = if !model.is_empty() {
        model
    } else if !vendor.is_empty() {
        vendor
    } else {
        upower_peripheral_kind(dev_type).to_owned()
    };
    let state = dbus::integer(props, "State").unwrap_or(0);
    Some(PeripheralBattery {
        path: path.to_owned(),
        name: neodesk_core::text::format_device_name(&raw_name),
        kind: upower_peripheral_kind(dev_type),
        percentage: pct,
        charging: state == 1,
    })
}

/// Whether `props` at `path` represents a system-powering battery slot (even if currently empty).
#[must_use]
pub fn is_system_battery_slot(path: &str, props: &Props) -> bool {
    !path.ends_with("/DisplayDevice")
        && dbus::integer(props, "Type") == Some(UPOWER_TYPE_BATTERY)
        && dbus::boolean(props, "PowerSupply")
}

/// Whether `props` at `path` represents a present system-powering battery (excluding peripherals and empty bays).
#[must_use]
pub fn is_system_battery(path: &str, props: &Props) -> bool {
    is_system_battery_slot(path, props) && dbus::boolean(props, "IsPresent")
}

fn owned(value: &Variant<'_>) -> OwnedVariant {
    value.try_to_owned().unwrap_or_else(|_| OwnedVariant::from(false))
}

fn nonneg_f64(props: &Props, key: &str) -> Option<f64> {
    match props.get(key).map(|v| &**v) {
        Some(Variant::Bool(_)) | None => None,
        Some(other) => dbus::value_number(other).filter(|v| v.is_finite() && *v >= 0.0),
    }
}

fn pos_f64(props: &Props, key: &str) -> Option<f64> {
    nonneg_f64(props, key).filter(|v| *v > 0.0)
}

fn state_of(props: &Props) -> i64 {
    props
        .get("State")
        .and_then(|v| match &**v {
            Variant::Bool(_) => None,
            other => dbus::value_integer(other),
        })
        .unwrap_or(0)
}

fn display_is_battery(display: &Props) -> bool {
    dbus::integer(display, "Type") == Some(UPOWER_TYPE_BATTERY)
        && dbus::boolean(display, "IsPresent")
        && display.contains_key("Percentage")
}

fn combined_state(batteries: &[&Props], display: Option<&Props>) -> i64 {
    let states: Vec<i64> = batteries.iter().map(|p| state_of(p)).collect();
    if states.contains(&UPOWER_STATE_CHARGING) {
        return UPOWER_STATE_CHARGING;
    }
    if states.contains(&UPOWER_STATE_DISCHARGING) {
        return UPOWER_STATE_DISCHARGING;
    }
    if states.contains(&UPOWER_STATE_PENDING_CHARGE) {
        return UPOWER_STATE_PENDING_CHARGE;
    }
    if states.contains(&UPOWER_STATE_PENDING_DISCHARGE) {
        return UPOWER_STATE_PENDING_DISCHARGE;
    }
    if !states.is_empty() && states.iter().all(|&s| s == UPOWER_STATE_FULL) {
        return UPOWER_STATE_FULL;
    }
    if let Some(d) = display.filter(|d| display_is_battery(d)) {
        let s = state_of(d);
        if s != 0 {
            return s;
        }
    }
    states.into_iter().find(|&s| s != 0).unwrap_or(0)
}

fn net_power_flow(list: &[&Props], state: i64, valid_display: Option<&Props>) -> (i64, f64) {
    let has_charging = list.iter().any(|p| state_of(p) == UPOWER_STATE_CHARGING);
    let has_discharging = list.iter().any(|p| state_of(p) == UPOWER_STATE_DISCHARGING);
    if has_charging && has_discharging {
        // Opposing flows: compute net signed power flow (+charging, -discharging) or defer to DisplayDevice.
        let charging_w: f64 =
            list.iter().filter(|p| state_of(p) == UPOWER_STATE_CHARGING).filter_map(|p| pos_f64(p, "EnergyRate")).sum();
        let discharging_w: f64 = list
            .iter()
            .filter(|p| state_of(p) == UPOWER_STATE_DISCHARGING)
            .filter_map(|p| pos_f64(p, "EnergyRate"))
            .sum();
        if charging_w > 0.0 || discharging_w > 0.0 {
            let net = charging_w - discharging_w;
            if net > 0.0 {
                return (UPOWER_STATE_CHARGING, net);
            }
            if net < 0.0 {
                return (UPOWER_STATE_DISCHARGING, -net);
            }
            return (state, 0.0);
        }
        return valid_display.map_or((state, 0.0), |d| (state_of(d), pos_f64(d, "EnergyRate").unwrap_or(0.0)));
    }
    let mut rate: f64 = list.iter().filter_map(|p| pos_f64(p, "EnergyRate")).sum();
    if rate == 0.0
        && let Some(disp_rate) = valid_display.and_then(|d| pos_f64(d, "EnergyRate"))
    {
        rate = disp_rate;
    }
    (state, rate)
}

fn combine_energy_and_times(list: &[&Props], state: i64, valid_display: Option<&Props>, out: &mut Props) {
    let all_have_full = list.iter().all(|p| pos_f64(p, "EnergyFull").is_some());
    let mut total_energy = 0.0;
    let mut total_energy_full = 0.0;
    if all_have_full {
        for p in list {
            let full = pos_f64(p, "EnergyFull").unwrap_or(0.0);
            let pct = nonneg_f64(p, "Percentage");
            let energy = match (nonneg_f64(p, "Energy"), pct) {
                (Some(e), Some(pct)) if ((e / full) * FULL_PERCENT - pct).abs() <= 1.0 => e,
                (_, Some(pct)) => full * (pct / FULL_PERCENT),
                (Some(e), None) => e,
                (None, None) => 0.0,
            };
            total_energy += energy;
            total_energy_full += full;
        }
        if total_energy_full > 0.0 {
            let pct = (FULL_PERCENT * total_energy / total_energy_full).clamp(0.0, FULL_PERCENT);
            out.insert("Percentage".into(), owned(&Variant::F64(pct)));
            out.insert("Energy".into(), owned(&Variant::F64(total_energy)));
            out.insert("EnergyFull".into(), owned(&Variant::F64(total_energy_full)));
        }
    } else if let Some(disp_pct) = valid_display.and_then(|d| nonneg_f64(d, "Percentage")) {
        out.insert("Percentage".into(), owned(&Variant::F64(disp_pct.clamp(0.0, FULL_PERCENT))));
    } else {
        let pcts: Vec<f64> = list.iter().filter_map(|p| nonneg_f64(p, "Percentage")).collect();
        if !pcts.is_empty() {
            #[allow(clippy::cast_precision_loss)]
            let mean = pcts.iter().sum::<f64>() / pcts.len() as f64;
            out.insert("Percentage".into(), owned(&Variant::F64(mean.clamp(0.0, FULL_PERCENT))));
        }
    }

    let (effective_state, total_rate) = net_power_flow(list, state, valid_display);
    out.insert("State".into(), OwnedVariant::from(u32::try_from(effective_state).unwrap_or(0)));
    if total_rate > 0.0 {
        out.insert("EnergyRate".into(), owned(&Variant::F64(total_rate)));
    }

    // Derive combined duration only from total energy & net rate (or valid DisplayDevice); never add
    // independent batteries' lifetimes, since concurrent packs discharge/charge in parallel.
    #[allow(clippy::cast_possible_truncation)]
    if effective_state == UPOWER_STATE_DISCHARGING {
        let tte = if total_energy_full > 0.0 && total_rate > 0.0 {
            (total_energy / total_rate * SECONDS_PER_HOUR).round() as i64
        } else if let Some(disp_tte) = valid_display.and_then(|d| pos_f64(d, "TimeToEmpty")) {
            disp_tte.round() as i64
        } else {
            0
        };
        if tte > 0 {
            out.insert("TimeToEmpty".into(), OwnedVariant::from(tte));
        }
    } else if effective_state == UPOWER_STATE_CHARGING {
        let ttf = if total_energy_full > 0.0 && total_rate > 0.0 && total_energy_full > total_energy {
            ((total_energy_full - total_energy) / total_rate * SECONDS_PER_HOUR).round() as i64
        } else if let Some(disp_ttf) = valid_display.and_then(|d| pos_f64(d, "TimeToFull")) {
            disp_ttf.round() as i64
        } else {
            0
        };
        if ttf > 0 {
            out.insert("TimeToFull".into(), OwnedVariant::from(ttf));
        }
    }
}

/// Combine properties across all present system-powering batteries (and optional UPower `DisplayDevice`).
///
/// - Zero batteries: uses `display` if it reports a present battery, else returns empty `Props`.
/// - One battery: preserves that battery's exact properties verbatim (including `ChargeCycles`), filling any
///   missing `Percentage` / `TimeToEmpty` / `TimeToFull` from a valid `display` if present.
/// - Two or more batteries: aggregates `Percentage` weighted by `EnergyFull`, sums `EnergyRate`, combines
///   `State` using UPower's `DisplayDevice` precedence, derives `TimeToEmpty`/`TimeToFull` from total energy and
///   rate (falling back to `display` or summed battery times), and computes `Capacity` (health) weighted by
///   `EnergyFullDesign`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn aggregate_system_batteries(batteries: &BTreeMap<String, Props>, display: Option<&Props>) -> Props {
    let valid_display = display.filter(|d| display_is_battery(d));
    if batteries.is_empty() {
        return valid_display.cloned().unwrap_or_default();
    }
    if batteries.len() == 1 {
        let mut props = batteries.values().next().cloned().unwrap_or_default();
        if let Some(disp) = valid_display {
            for key in ["Percentage", "TimeToEmpty", "TimeToFull"] {
                if !props.contains_key(key)
                    && let Some(val) = disp.get(key)
                {
                    props.insert(key.to_owned(), val.clone());
                }
            }
        }
        return props;
    }

    let list: Vec<&Props> = batteries.values().collect();
    let mut out = Props::new();
    let state = combined_state(&list, valid_display);
    out.insert("State".into(), OwnedVariant::from(u32::try_from(state).unwrap_or(0)));
    combine_energy_and_times(&list, state, valid_display, &mut out);

    let mut design_full = 0.0;
    let mut design_cap = 0.0;
    for p in &list {
        if let (Some(full), Some(design)) = (pos_f64(p, "EnergyFull"), pos_f64(p, "EnergyFullDesign")) {
            design_full += full;
            design_cap += design;
        }
    }
    if design_cap > 0.0 {
        out.insert("Capacity".into(), owned(&Variant::F64(FULL_PERCENT * design_full / design_cap)));
    } else {
        let caps: Vec<f64> = list.iter().filter_map(|p| pos_f64(p, "Capacity")).collect();
        if !caps.is_empty() {
            let mean = caps.iter().sum::<f64>() / caps.len() as f64;
            out.insert("Capacity".into(), owned(&Variant::F64(mean)));
        }
    }
    out
}

/// A battery, a charger, a mouse or another of UPower's devices.
#[derive(Default)]
struct Device {
    /// What UPower says about it (None: it hasn't answered yet).
    props: Option<Props>,
    /// The number of the read that said it: the answer to an older one can come later.
    read: u64,
}

/// UPower's battery, wireless peripheral batteries, whether the computer runs on battery, and the power profile.
pub struct Power {
    bus: Option<Connection>,
    /// The combined system battery UPower properties across all present power-supply batteries.
    pub battery: RefCell<Props>,
    /// All of UPower's devices by object path, without the `DisplayDevice`.
    devices: RefCell<BTreeMap<String, Device>>,
    /// UPower `DisplayDevice` properties (used as fallback when individual batteries omit derived fields).
    display_device: RefCell<Props>,
    /// Connected wireless peripheral batteries (headsets, mice, keyboards, controllers).
    pub peripherals: RefCell<Vec<PeripheralBattery>>,
    /// Whether the computer runs on battery (None: UPower did not say).
    pub on_battery: Cell<Option<bool>>,
    /// UPower has listed its devices.
    pub upower_scanned: Cell<bool>,
    /// The power profile (None while power-profiles-daemon is not running).
    pub profile: RefCell<Option<String>>,
    /// An open power flyout.
    pub listeners: Listeners,
    subscriptions: RefCell<Vec<Subscription>>,
    device_subscriptions: RefCell<BTreeMap<String, Subscription>>,
    /// How many reads of a device have been started.
    reads: Cell<u64>,
    scan_gen: Cell<u64>,
    /// Monotonic UPower service epoch incremented whenever UPower disappears or changes owner.
    upower_gen: Cell<u64>,
    /// Where the kernel lists its batteries.
    kernel_supplies: PathBuf,
}

impl Power {
    /// Follow UPower and power-profiles-daemon on the system `bus` (None: nothing to follow).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Rc<Self> {
        let power = Rc::new(Self {
            bus: bus.clone(),
            battery: RefCell::new(Props::new()),
            devices: RefCell::new(BTreeMap::new()),
            display_device: RefCell::new(Props::new()),
            peripherals: RefCell::new(Vec::new()),
            on_battery: Cell::new(None),
            upower_scanned: Cell::new(false),
            profile: RefCell::new(None),
            listeners: Listeners::default(),
            subscriptions: RefCell::new(Vec::new()),
            device_subscriptions: RefCell::new(BTreeMap::new()),
            reads: Cell::new(0),
            scan_gen: Cell::new(0),
            upower_gen: Cell::new(0),
            kernel_supplies: PathBuf::from(battery::POWER_SUPPLY_DIR),
        });
        let Some(bus) = bus else { return power };
        let mut subscriptions = Vec::new();
        for (name, path, interface) in [
            (UPOWER, UPOWER_DISPLAY, UPOWER_DEVICE),
            (UPOWER, UPOWER_PATH, UPOWER),
            (PROFILES, PROFILES_PATH, PROFILES),
        ] {
            let (weak, ready) = (Rc::downgrade(&power), Rc::downgrade(&power));
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", path, interface),
                move |_| {
                    if let Some(power) = weak.upgrade() {
                        power.read(name, path, interface);
                    }
                },
                move || {
                    if let Some(power) = ready.upgrade() {
                        power.read(name, path, interface);
                    }
                },
            ));
        }
        for signal in ["DeviceAdded", "DeviceRemoved"] {
            let (weak, ready) = (Rc::downgrade(&power), Rc::downgrade(&power));
            let initial_scan = signal == "DeviceAdded";
            subscriptions.push(dbus::subscribe(
                &bus,
                dbus::rule(None, Some(UPOWER), Some(signal), Some(UPOWER_PATH)),
                move |_| {
                    if let Some(power) = weak.upgrade() {
                        power.scan_devices();
                    }
                },
                move || {
                    if initial_scan && let Some(power) = ready.upgrade() {
                        power.scan_devices();
                    }
                },
            ));
        }
        power.subscribe_name_owners(&bus, &mut subscriptions);
        power.subscriptions.replace(subscriptions);
        power
    }

    fn subscribe_name_owners(self: &Rc<Self>, bus: &Connection, subscriptions: &mut Vec<Subscription>) {
        let weak = Rc::downgrade(self);
        subscriptions.push(dbus::subscribe(
            bus,
            dbus::rule_arg0(dbus::DBUS, "NameOwnerChanged", dbus::DBUS_PATH, UPOWER),
            move |msg| {
                let Some(power) = weak.upgrade() else { return };
                if let Ok((_, _, new_owner)) = msg.body().deserialize::<(String, String, String)>() {
                    power.clear_upower();
                    if !new_owner.is_empty() {
                        power.refresh_upower();
                        let epoch = power.upower_gen.get();
                        let retry = Rc::downgrade(&power);
                        glib::timeout_add_local_once(Duration::from_millis(150), move || {
                            if let Some(power) = retry.upgrade()
                                && power.upower_gen.get() == epoch
                                && (!power.every_device_answered() || power.on_battery.get().is_none())
                            {
                                power.refresh_upower();
                            }
                        });
                    }
                }
            },
            || {},
        ));
        let weak = Rc::downgrade(self);
        subscriptions.push(dbus::subscribe(
            bus,
            dbus::rule_arg0(dbus::DBUS, "NameOwnerChanged", dbus::DBUS_PATH, PROFILES),
            move |msg| {
                let Some(power) = weak.upgrade() else { return };
                if let Ok((_, _, new_owner)) = msg.body().deserialize::<(String, String, String)>() {
                    if new_owner.is_empty() {
                        if power.profile.replace(None).is_some() {
                            power.listeners.notify();
                        }
                    } else {
                        power.read(PROFILES, PROFILES_PATH, PROFILES);
                    }
                }
            },
            || {},
        ));
    }

    fn clear_upower(&self) {
        self.upower_gen.set(self.upower_gen.get().wrapping_add(1));
        self.scan_gen.set(self.scan_gen.get().wrapping_add(1));
        self.device_subscriptions.borrow_mut().clear();
        self.devices.borrow_mut().clear();
        self.display_device.borrow_mut().clear();
        self.battery.borrow_mut().clear();
        self.peripherals.borrow_mut().clear();
        self.on_battery.set(None);
        self.upower_scanned.set(false);
        self.listeners.notify();
    }

    fn refresh_upower(self: &Rc<Self>) {
        self.read(UPOWER, UPOWER_DISPLAY, UPOWER_DEVICE);
        self.read(UPOWER, UPOWER_PATH, UPOWER);
        self.scan_devices();
    }

    fn recompute_batteries(&self) {
        let devices = self.devices.borrow();
        let answers = || devices.iter().filter_map(|(path, device)| Some((path, device.props.as_ref()?)));
        let batteries: BTreeMap<String, Props> = answers()
            .filter(|(path, props)| is_system_battery(path, props))
            .map(|(path, props)| (path.clone(), props.clone()))
            .collect();
        let display = self.display_device.borrow();
        self.battery.replace(aggregate_system_batteries(&batteries, (!display.is_empty()).then_some(&*display)));
        let mut peripherals: Vec<PeripheralBattery> =
            answers().filter_map(|(path, props)| parse_peripheral_battery(path, props)).collect();
        peripherals.sort_by_key(|peripheral| peripheral.name.to_lowercase());
        self.peripherals.replace(peripherals);
    }

    /// Ask UPower which devices there are, and follow each of them.
    pub fn scan_devices(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let generation = self.scan_gen.get().wrapping_add(1);
        self.scan_gen.set(generation);
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Vec<OwnedObjectPath>,), _> =
                dbus::call_for(&bus, (UPOWER, UPOWER_PATH, UPOWER, "EnumerateDevices"), &(), CALL_TIMEOUT).await;
            let Ok((paths,)) = reply else { return };
            let Some(power) = weak.upgrade() else { return };
            if power.scan_gen.get() != generation {
                return;
            }
            let listed =
                paths.iter().map(|path| path.as_str().to_owned()).filter(|path| path != UPOWER_DISPLAY).collect();
            power.follow_devices(&bus, &listed);
            power.upower_scanned.set(true);
            power.recompute_batteries();
            if power.on_battery.get().is_none() {
                power.read(UPOWER, UPOWER_PATH, UPOWER);
            }
            if power.display_device.borrow().is_empty() {
                power.read(UPOWER, UPOWER_DISPLAY, UPOWER_DEVICE);
            }
            power.listeners.notify();
        });
    }

    /// Read each of the `listed` devices once it can be followed by signal, and forget those that are gone.
    fn follow_devices(self: &Rc<Self>, bus: &Connection, listed: &BTreeSet<String>) {
        self.device_subscriptions.borrow_mut().retain(|path, _| listed.contains(path));
        self.devices.borrow_mut().retain(|path, _| listed.contains(path));
        for path in listed {
            let known = self.devices.borrow().get(path).map(|device| device.props.is_some());
            match known {
                Some(true) => {}
                Some(false) => self.read_device(path.clone()),
                None => {
                    self.devices.borrow_mut().insert(path.clone(), Device::default());
                    let subscription = self.subscribe_device(bus, path);
                    self.device_subscriptions.borrow_mut().insert(path.clone(), subscription);
                }
            }
        }
    }

    fn subscribe_device(self: &Rc<Self>, bus: &Connection, path: &str) -> Subscription {
        let (changed, ready) = (Rc::downgrade(self), Rc::downgrade(self));
        let (changed_path, ready_path) = (path.to_owned(), path.to_owned());
        dbus::subscribe(
            bus,
            dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", path, UPOWER_DEVICE),
            move |_| {
                if let Some(power) = changed.upgrade() {
                    power.read_device(changed_path.clone());
                }
            },
            move || {
                if let Some(power) = ready.upgrade() {
                    power.read_device(ready_path);
                }
            },
        )
    }

    fn read_device(self: &Rc<Self>, path: String) {
        let Some(bus) = self.bus.clone() else { return };
        let read = self.reads.get().wrapping_add(1);
        self.reads.set(read);
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Props,), _> = dbus::call_for(
                &bus,
                (UPOWER, path.as_str(), dbus::PROPERTIES, "GetAll"),
                &(UPOWER_DEVICE,),
                CALL_TIMEOUT,
            )
            .await;
            // No answer doesn't mean that the device is gone: UPower says that with a signal.
            let Ok((props,)) = reply else { return };
            let Some(power) = weak.upgrade() else { return };
            if power.take_answer(&path, read, props) {
                power.recompute_batteries();
                power.listeners.notify();
            }
        });
    }

    /// Keep what UPower said about the device at `path` in answer to this `read`, unless it is old news.
    fn take_answer(&self, path: &str, read: u64, props: Props) -> bool {
        let mut devices = self.devices.borrow_mut();
        let Some(device) = devices.get_mut(path).filter(|device| device.read < read) else { return false };
        *device = Device { props: Some(props), read };
        true
    }

    fn read(self: &Rc<Self>, name: &'static str, path: &'static str, interface: &'static str) {
        let Some(bus) = self.bus.clone() else { return };
        let upower_gen = self.upower_gen.get();
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<(Props,), _> =
                dbus::call_for(&bus, (name, path, dbus::PROPERTIES, "GetAll"), &(interface,), CALL_TIMEOUT).await;
            let Some(power) = weak.upgrade() else { return };
            if name == UPOWER && power.upower_gen.get() != upower_gen {
                return;
            }
            let values = match reply {
                Ok((values,)) => values,
                Err(_) if name == UPOWER => return,
                Err(_) => Props::new(),
            };
            if path == UPOWER_DISPLAY {
                power.display_device.replace(values);
                power.recompute_batteries();
            } else if interface == UPOWER {
                let on_battery = values.get("OnBattery").and_then(|v| match **v {
                    Variant::Bool(b) => Some(b),
                    _ => None,
                });
                power.on_battery.set(on_battery);
            } else {
                let profile = values.get("ActiveProfile").and_then(|v| match &**v {
                    Variant::Str(s) => Some(s.to_string()),
                    _ => None,
                });
                power.profile.replace(profile);
            }
            power.listeners.notify();
        });
    }

    /// Switch power-profiles-daemon to `profile` (its change signal then updates `profile`).
    pub fn set_profile(&self, profile: &str) {
        let Some(bus) = self.bus.clone() else { return };
        let body = (PROFILES.to_owned(), "ActiveProfile".to_owned(), Variant::from(profile.to_owned()));
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (PROFILES, PROFILES_PATH, dbus::PROPERTIES, "Set"), &body, CALL_TIMEOUT).await;
        });
    }

    /// The system battery now, from UPower or from the kernel (None: no battery).
    #[must_use]
    pub fn snapshot(&self) -> Option<BatterySnapshot> {
        // A device that hasn't answered may be a battery. The kernel knows all of them.
        if !self.every_device_answered()
            && let Some(snapshot) = battery::read_sysfs(&self.kernel_supplies)
        {
            return Some(snapshot);
        }
        battery_snapshot(&self.battery.borrow(), self.on_battery.get())
    }

    fn every_device_answered(&self) -> bool {
        self.upower_scanned.get() && self.devices.borrow().values().all(|device| device.props.is_some())
    }
}

/// Convert aggregated UPower battery properties and `OnBattery` flag into a unified [`BatterySnapshot`].
#[must_use]
pub fn battery_snapshot(props: &Props, on_battery: Option<bool>) -> Option<BatterySnapshot> {
    let percentage = nonneg_f64(props, "Percentage")?;
    let state = state_of(props);
    let kind = match state {
        UPOWER_STATE_CHARGING => BatteryKind::Charging,
        UPOWER_STATE_DISCHARGING => BatteryKind::Discharging,
        UPOWER_STATE_FULL => BatteryKind::Full,
        UPOWER_STATE_PENDING_CHARGE => BatteryKind::NotCharging,
        _ => BatteryKind::Unknown,
    };
    let effective_on_battery = on_battery.or_else(|| {
        props.get("OnBattery").map(|v| match &**v {
            Variant::Bool(b) => *b,
            other => dbus::value_number(other).is_some_and(|n| n != 0.0),
        })
    });
    let plugged_in = effective_on_battery.map(|on_bat| !on_bat);
    let seconds_left = match kind {
        BatteryKind::Charging => pos_f64(props, "TimeToFull"),
        BatteryKind::Discharging => pos_f64(props, "TimeToEmpty"),
        _ if plugged_in == Some(false) => pos_f64(props, "TimeToEmpty"),
        _ => None,
    };
    let power_watts = pos_f64(props, "EnergyRate");
    let health_percent = pos_f64(props, "Capacity");
    let charge_cycles = props
        .get("ChargeCycles")
        .and_then(|v| match &**v {
            Variant::Bool(_) => None,
            other => dbus::value_integer(other),
        })
        .filter(|c| *c >= 0);
    Some(BatterySnapshot { percentage, kind, plugged_in, seconds_left, power_watts, health_percent, charge_cycles })
}

#[cfg(test)]
mod tests {
    use zbus::OwnedVariant;

    use super::*;

    const BAT0: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
    const MOUSE: &str = "/org/freedesktop/UPower/devices/mouse_1";

    fn charging_to(pct: f64) -> Props {
        sys_bat_props(BatSpec {
            pct,
            state: 1,
            energy: pct / 2.0,
            full: 50.0,
            design: 50.0,
            rate: 12.0,
            tte: 0,
            cycles: 4,
        })
    }

    #[derive(Clone, Copy)]
    struct BatSpec {
        pct: f64,
        state: u32,
        energy: f64,
        full: f64,
        design: f64,
        rate: f64,
        tte: i64,
        cycles: i32,
    }

    fn sys_bat_props(spec: BatSpec) -> Props {
        let mut props = Props::new();
        props.insert("PowerSupply".into(), OwnedVariant::from(true));
        props.insert("IsPresent".into(), OwnedVariant::from(true));
        props.insert("Type".into(), OwnedVariant::from(2_u32));
        props.insert("Percentage".into(), Variant::F64(spec.pct).try_to_owned().unwrap());
        props.insert("State".into(), OwnedVariant::from(spec.state));
        props.insert("Energy".into(), Variant::F64(spec.energy).try_to_owned().unwrap());
        props.insert("EnergyFull".into(), Variant::F64(spec.full).try_to_owned().unwrap());
        if spec.design > 0.0 {
            props.insert("EnergyFullDesign".into(), Variant::F64(spec.design).try_to_owned().unwrap());
            props.insert("Capacity".into(), Variant::F64(100.0 * spec.full / spec.design).try_to_owned().unwrap());
        }
        if spec.rate > 0.0 {
            props.insert("EnergyRate".into(), Variant::F64(spec.rate).try_to_owned().unwrap());
        }
        if spec.tte > 0 {
            props.insert("TimeToEmpty".into(), OwnedVariant::from(spec.tte));
        }
        if spec.cycles >= 0 {
            props.insert("ChargeCycles".into(), OwnedVariant::from(spec.cycles));
        }
        props
    }

    #[test]
    fn parses_upower_peripheral_batteries_and_skips_system_batteries() {
        let mut mouse = Props::new();
        mouse.insert("PowerSupply".into(), OwnedVariant::from(false));
        mouse.insert("IsPresent".into(), OwnedVariant::from(true));
        mouse.insert("Type".into(), OwnedVariant::from(5_u32));
        mouse.insert("Model".into(), Variant::from("MX Master 3S").try_to_owned().unwrap());
        mouse.insert("Percentage".into(), Variant::F64(82.0).try_to_owned().unwrap());
        mouse.insert("State".into(), OwnedVariant::from(2_u32));
        let parsed = parse_peripheral_battery("/org/freedesktop/UPower/devices/mouse_dev_1", &mouse).expect("mouse");
        assert_eq!(parsed.name, "MX Master 3S");
        assert_eq!(parsed.kind, "Mouse");
        assert_eq!(parsed.percentage, 82);
        assert!(!parsed.charging);
        assert!(!is_system_battery("/org/freedesktop/UPower/devices/mouse_dev_1", &mouse));

        // Laptop system batteries (any name: BAT0, BAT1, BATT, test_battery) are system batteries, not peripherals.
        let bat1 = sys_bat_props(BatSpec {
            pct: 50.0,
            state: 2,
            energy: 25.0,
            full: 50.0,
            design: 55.0,
            rate: 8.0,
            tte: 11250,
            cycles: 40,
        });
        assert!(parse_peripheral_battery("/org/freedesktop/UPower/devices/battery_BAT1", &bat1).is_none());
        assert!(is_system_battery("/org/freedesktop/UPower/devices/battery_BAT1", &bat1));
        assert!(is_system_battery("/org/freedesktop/UPower/devices/battery_test_battery", &bat1));
        assert!(!is_system_battery(UPOWER_DISPLAY, &bat1));

        let mut absent = bat1;
        absent.insert("IsPresent".into(), OwnedVariant::from(false));
        assert!(is_system_battery_slot("/org/freedesktop/UPower/devices/battery_BAT1", &absent));
        assert!(!is_system_battery("/org/freedesktop/UPower/devices/battery_BAT1", &absent));
    }

    #[test]
    fn aggregates_single_non_bat0_and_multiple_system_batteries() {
        // Single non-BAT0 battery preserves exact fields including ChargeCycles.
        let mut one = BTreeMap::new();
        one.insert(
            "/org/freedesktop/UPower/devices/battery_test_battery".to_owned(),
            sys_bat_props(BatSpec {
                pct: 50.0,
                state: 2,
                energy: 25.0,
                full: 50.0,
                design: 55.0,
                rate: 10.0,
                tte: 9000,
                cycles: 12,
            }),
        );
        let single = aggregate_system_batteries(&one, None);
        assert_eq!(nonneg_f64(&single, "Percentage"), Some(50.0));
        assert_eq!(state_of(&single), UPOWER_STATE_DISCHARGING);
        assert_eq!(nonneg_f64(&single, "EnergyRate"), Some(10.0));
        assert_eq!(dbus::integer(&single, "ChargeCycles"), Some(12));

        // Dual batteries: BAT0 (24 Wh @ 50%, 80% health, 6 W) + BAT1 (72 Wh @ 100%, 90% health, 6 W)
        // Energy-weighted charge = (12 + 72) / (24 + 72) = 84 / 96 = 87.5%.
        // Total rate = 12 W -> TimeToEmpty = 84 / 12 * 3600 = 25200 s.
        // Design-weighted health = (24 + 72) / (30 + 80) = 96 / 110 = 87.27%.
        let mut two = BTreeMap::new();
        two.insert(
            "/org/freedesktop/UPower/devices/battery_BAT0".to_owned(),
            sys_bat_props(BatSpec {
                pct: 50.0,
                state: 2,
                energy: 12.0,
                full: 24.0,
                design: 30.0,
                rate: 6.0,
                tte: 7200,
                cycles: 200,
            }),
        );
        two.insert(
            "/org/freedesktop/UPower/devices/battery_BAT1".to_owned(),
            sys_bat_props(BatSpec {
                pct: 100.0,
                state: 4,
                energy: 72.0,
                full: 72.0,
                design: 80.0,
                rate: 6.0,
                tte: 0,
                cycles: 30,
            }),
        );
        let combined = aggregate_system_batteries(&two, None);
        assert!((nonneg_f64(&combined, "Percentage").unwrap() - 87.5).abs() < 1e-6);
        assert_eq!(state_of(&combined), UPOWER_STATE_DISCHARGING);
        assert!((nonneg_f64(&combined, "EnergyRate").unwrap() - 12.0).abs() < 1e-6);
        assert_eq!(dbus::integer(&combined, "TimeToEmpty"), Some(25_200));
        assert!((nonneg_f64(&combined, "Capacity").unwrap() - (9600.0 / 110.0)).abs() < 1e-6);
        assert!(!combined.contains_key("ChargeCycles"), "dual batteries must not emit summed cycle counts");

        // Mixed Charging + Full reports Charging; both Full reports Full.
        two.get_mut("/org/freedesktop/UPower/devices/battery_BAT0")
            .unwrap()
            .insert("State".into(), OwnedVariant::from(1_u32));
        assert_eq!(state_of(&aggregate_system_batteries(&two, None)), UPOWER_STATE_CHARGING);
        two.get_mut("/org/freedesktop/UPower/devices/battery_BAT0")
            .unwrap()
            .insert("State".into(), OwnedVariant::from(4_u32));
        assert_eq!(state_of(&aggregate_system_batteries(&two, None)), UPOWER_STATE_FULL);
    }

    #[test]
    fn opposing_charge_flows_and_missing_rate_do_not_double_times() {
        // Opposing charge flows (BAT0 charging at 5 W while BAT1 discharges at 10 W) -> net discharging at 5 W.
        let mut opposing = BTreeMap::new();
        opposing.insert(
            "/org/freedesktop/UPower/devices/battery_BAT0".to_owned(),
            sys_bat_props(BatSpec {
                pct: 50.0,
                state: 1,
                energy: 25.0,
                full: 50.0,
                design: 50.0,
                rate: 5.0,
                tte: 0,
                cycles: 10,
            }),
        );
        opposing.insert(
            "/org/freedesktop/UPower/devices/battery_BAT1".to_owned(),
            sys_bat_props(BatSpec {
                pct: 50.0,
                state: 2,
                energy: 25.0,
                full: 50.0,
                design: 50.0,
                rate: 10.0,
                tte: 9000,
                cycles: 10,
            }),
        );
        let net = aggregate_system_batteries(&opposing, None);
        assert_eq!(state_of(&net), UPOWER_STATE_DISCHARGING);
        assert!((nonneg_f64(&net, "EnergyRate").unwrap() - 5.0).abs() < 1e-6);
        assert_eq!(dbus::integer(&net, "TimeToEmpty"), Some(36_000));
        assert!(!net.contains_key("TimeToFull"));

        // Without energy/rate or valid DisplayDevice, never sum concurrent batteries' individual lifetimes.
        let mut no_rate = BTreeMap::new();
        for path in ["/org/freedesktop/UPower/devices/battery_BAT0", "/org/freedesktop/UPower/devices/battery_BAT1"] {
            let mut p = Props::new();
            p.insert("PowerSupply".into(), OwnedVariant::from(true));
            p.insert("IsPresent".into(), OwnedVariant::from(true));
            p.insert("Type".into(), OwnedVariant::from(2_u32));
            p.insert("Percentage".into(), Variant::F64(50.0).try_to_owned().unwrap());
            p.insert("State".into(), OwnedVariant::from(2_u32));
            p.insert("TimeToEmpty".into(), OwnedVariant::from(7200_i64));
            no_rate.insert(path.to_owned(), p);
        }
        let no_rate_combined = aggregate_system_batteries(&no_rate, None);
        assert_eq!(nonneg_f64(&no_rate_combined, "Percentage"), Some(50.0));
        assert!(!no_rate_combined.contains_key("TimeToEmpty"));
    }

    #[test]
    fn clear_upower_invalidates_cached_battery_and_reenables_fallback() {
        let power = Power::new(None);
        power.devices.borrow_mut().insert(BAT0.to_owned(), Device::default());
        assert!(power.take_answer(BAT0, 1, charging_to(62.0)));
        power.on_battery.set(Some(false));
        power.upower_scanned.set(true);
        power.recompute_batteries();
        let cached = power.snapshot().expect("cached UPower snapshot");
        assert!((cached.percentage - 62.0).abs() < 1e-6);
        assert_eq!(cached.plugged_in, Some(true));

        let prev_upower_gen = power.upower_gen.get();
        let prev_scan_gen = power.scan_gen.get();
        power.clear_upower();

        assert!(power.battery.borrow().is_empty());
        assert!(power.devices.borrow().is_empty());
        assert!(power.display_device.borrow().is_empty());
        assert!(power.peripherals.borrow().is_empty());
        assert_eq!(power.on_battery.get(), None);
        assert!(!power.upower_scanned.get());
        assert_ne!(power.upower_gen.get(), prev_upower_gen);
        assert_ne!(power.scan_gen.get(), prev_scan_gen);
        assert!(battery_snapshot(&power.battery.borrow(), power.on_battery.get()).is_none());
    }

    #[test]
    fn until_every_device_has_answered_the_kernel_says_how_full_the_battery_is() {
        let supplies = tempfile::tempdir().expect("a folder");
        let kernel = supplies.path().join("BAT0");
        std::fs::create_dir(&kernel).expect("a battery");
        for (name, value) in [("type", "Battery"), ("capacity", "88"), ("status", "Discharging")] {
            std::fs::write(kernel.join(name), value).expect("one of its files");
        }
        let mut power = Power::new(None);
        Rc::get_mut(&mut power).expect("the only owner").kernel_supplies = supplies.path().to_owned();
        let percentage = || power.snapshot().map(|snapshot| snapshot.percentage);

        // UPower has listed a mouse and the battery, and only the mouse has answered.
        power.devices.borrow_mut().insert(BAT0.to_owned(), Device::default());
        power.devices.borrow_mut().insert(MOUSE.to_owned(), Device::default());
        power.upower_scanned.set(true);
        assert!(power.take_answer(MOUSE, 1, Props::new()));
        power.recompute_batteries();
        assert_eq!(percentage(), Some(88.0));

        assert!(power.take_answer(BAT0, 2, charging_to(62.0)));
        power.recompute_batteries();
        assert_eq!(percentage(), Some(62.0));
    }

    #[test]
    fn a_late_answer_does_not_replace_a_newer_one() {
        let power = Power::new(None);
        assert!(!power.take_answer(BAT0, 1, charging_to(60.0)), "UPower hasn't listed this device");
        power.devices.borrow_mut().insert(BAT0.to_owned(), Device::default());
        assert!(power.take_answer(BAT0, 3, charging_to(62.0)));
        assert!(!power.take_answer(BAT0, 2, charging_to(61.0)));
        power.recompute_batteries();
        assert_eq!(nonneg_f64(&power.battery.borrow(), "Percentage"), Some(62.0));
    }
}
