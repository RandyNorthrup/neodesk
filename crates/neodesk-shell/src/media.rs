//! Session removable-media manager: `UDisks2` auto-mount, native notifications with Open/Eject actions, and IPC.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use neodesk_services::udisks::{
    RemovableVolume, UDISKS_BUS, UDISKS_ROOT, format_size, list_removable, mount_volume, safe_eject,
};
use serde_json::{Value, json};

const NOTIFY_BUS: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";

struct Inner {
    system_bus: gio::DBusConnection,
    session_bus: Option<gio::DBusConnection>,
    /// Notification ID -> `(object_path, mount_point)` so clicking Open/Eject acts on the right drive.
    pending_actions: RefCell<HashMap<u32, (String, String)>>,
    _udisks_sub: gio::SignalSubscription,
    _notify_sub: Option<gio::SignalSubscription>,
}

/// Active removable-media monitor living inside `neodesk-shell`.
#[derive(Clone)]
pub struct MediaManager {
    inner: Rc<Inner>,
}

impl MediaManager {
    /// Start monitoring `UDisks2` on the system bus (returns `None` cleanly when no system bus is available).
    #[must_use]
    pub fn start() -> Option<Self> {
        let system_bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
        let session_bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();

        let pending_actions: Rc<RefCell<HashMap<u32, (String, String)>>> = Rc::new(RefCell::new(HashMap::new()));

        let sys_for_added = system_bus.clone();
        let sess_for_added = session_bus.clone();
        let actions_for_added = Rc::clone(&pending_actions);
        let udisks_sub = system_bus.subscribe_to_signal(
            Some(UDISKS_BUS),
            Some("org.freedesktop.DBus.ObjectManager"),
            Some("InterfacesAdded"),
            Some(UDISKS_ROOT),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(path) = signal.parameters.child_value(0).str().map(str::to_owned) else { return };
                on_interfaces_added(&sys_for_added, sess_for_added.as_ref(), &actions_for_added, &path);
            },
        );

        let sys_for_act = system_bus.clone();
        let actions_for_act = Rc::clone(&pending_actions);
        let notify_sub = session_bus.as_ref().map(|bus| {
            bus.subscribe_to_signal(
                Some(NOTIFY_BUS),
                Some(NOTIFY_IFACE),
                Some("ActionInvoked"),
                Some(NOTIFY_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some(nid) = signal.parameters.child_value(0).get::<u32>() else { return };
                    let Some(action) = signal.parameters.child_value(1).str().map(str::to_owned) else { return };
                    let Some((obj_path, mount_point)) = actions_for_act.borrow_mut().remove(&nid) else { return };
                    handle_notification_action(&sys_for_act, &obj_path, &mount_point, &action);
                },
            )
        });

        Some(Self {
            inner: Rc::new(Inner {
                system_bus,
                session_bus,
                pending_actions: RefCell::new(HashMap::new()),
                _udisks_sub: udisks_sub,
                _notify_sub: notify_sub,
            }),
        })
    }

    /// Handle a warm-socket `media` IPC request (`list` or `eject`).
    ///
    /// # Errors
    /// Returns an error if the action is unknown or `UDisks2` refuses the operation.
    pub fn handle_request(&self, args: &serde_json::Map<String, Value>) -> Result<Value, String> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "" | "list" => {
                let vols = list_removable(&self.inner.system_bus)?;
                let rows: Vec<Value> = vols.iter().map(volume_json).collect();
                Ok(json!({"volumes": rows}))
            }
            "eject" => {
                let target = args.get("target").and_then(Value::as_str).unwrap_or("").trim();
                if target.is_empty() {
                    return Err("media eject: specify a device, mount point, or object path".to_owned());
                }
                let vols = list_removable(&self.inner.system_bus)?;
                let vol = vols
                    .into_iter()
                    .find(|v| {
                        v.object_path == target
                            || v.device == target
                            || v.label.eq_ignore_ascii_case(target)
                            || v.mount_points.iter().any(|mp| mp == target)
                    })
                    .ok_or_else(|| format!("media eject: no removable volume matching {target:?}"))?;
                safe_eject(&self.inner.system_bus, &vol)?;
                if let Some(bus) = &self.inner.session_bus {
                    let _ = send_notification(
                        bus,
                        "Safe to remove",
                        &format!("{} can now be unplugged safely.", vol.label),
                        &[],
                    );
                }
                let _ = self.inner.pending_actions.borrow().len();
                Ok(json!({"ejected": vol.label, "device": vol.device}))
            }
            other => Err(format!(
                "media: unknown action {} (list, eject)",
                neodesk_core::pyrepr::string(other)
            )),
        }
    }
}

fn volume_json(vol: &RemovableVolume) -> Value {
    json!({
        "object_path": vol.object_path,
        "device": vol.device,
        "label": vol.label,
        "fs_type": vol.fs_type,
        "size_bytes": vol.size_bytes,
        "size": format_size(vol.size_bytes),
        "mount_points": vol.mount_points,
        "can_power_off": vol.can_power_off,
    })
}

fn on_interfaces_added(
    system_bus: &gio::DBusConnection,
    session_bus: Option<&gio::DBusConnection>,
    pending_actions: &RefCell<HashMap<u32, (String, String)>>,
    added_path: &str,
) {
    let Ok(vols) = list_removable(system_bus) else { return };
    let Some(vol) = vols.into_iter().find(|v| v.object_path == added_path) else { return };
    let mount_point = if let Some(existing) = vol.mount_points.first() {
        existing.clone()
    } else {
        match mount_volume(system_bus, &vol.object_path) {
            Ok(mp) => mp,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "auto-mount {} failed: {err}", vol.label);
                return;
            }
        }
    };
    let Some(bus) = session_bus else { return };
    let body = format!("{} ({}) mounted at {mount_point}", vol.label, format_size(vol.size_bytes));
    if let Some(nid) = send_notification(
        bus,
        "Removable drive connected",
        &body,
        &["open", "Open in File Explorer", "eject", "Safely Eject"],
    ) {
        pending_actions.borrow_mut().insert(nid, (vol.object_path, mount_point));
    }
}

fn handle_notification_action(system_bus: &gio::DBusConnection, obj_path: &str, mount_point: &str, action: &str) {
    match action {
        "open" => {
            let _ = std::process::Command::new("neodesk")
                .args(["explorer", mount_point])
                .spawn();
        }
        "eject" => {
            if let Ok(vols) = list_removable(system_bus)
                && let Some(vol) = vols.into_iter().find(|v| v.object_path == obj_path)
                && let Err(err) = safe_eject(system_bus, &vol)
            {
                glib::g_warning!("neodesk-shell", "safe eject {} failed: {err}", vol.label);
            }
        }
        _ => {}
    }
}

fn send_notification(bus: &gio::DBusConnection, summary: &str, body: &str, actions: &[&str]) -> Option<u32> {
    let hints = glib::VariantDict::new(None);
    hints.insert("urgency", 1_u8);
    let action_vec: Vec<&str> = actions.to_vec();
    let params = glib::Variant::tuple_from_iter([
        glib::Variant::from("NeoDesk Drives"),
        glib::Variant::from(0_u32),
        glib::Variant::from("drive-removable-media-usb-symbolic"),
        glib::Variant::from(summary),
        glib::Variant::from(body),
        glib::Variant::from(action_vec),
        hints.end(),
        glib::Variant::from(8000_i32),
    ]);
    let reply = bus
        .call_sync(
            Some(NOTIFY_BUS),
            NOTIFY_PATH,
            NOTIFY_IFACE,
            "Notify",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            1500,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.child_value(0).get::<u32>()
}
