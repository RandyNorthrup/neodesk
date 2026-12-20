// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Session removable-media manager: `UDisks2` auto-mount, native notifications with Open/Eject actions, and IPC.

use std::rc::Rc;

use neodesk_services::udisks::{RemovableVolume, format_size, list_removable, safe_eject};
use serde_json::{Value, json};

const NOTIFY_BUS: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NOTIFY_IFACE: &str = "org.freedesktop.Notifications";

struct Inner {
    system_bus: gio::DBusConnection,
    session_bus: Option<gio::DBusConnection>,
}

/// Active removable-media CLI/IPC manager living inside `neodesk-shell` (`neodesk media list|eject`).
///
/// Hotplug automounting, persistent drive-letter sync, and Windows `AutoPlay`-style interactive toasts are handled
/// cleanly by [`crate::drives::DriveManager`] so every drive fires exactly one rich `AutoPlay` toast.
#[derive(Clone)]
pub struct MediaManager {
    inner: Rc<Inner>,
}

impl MediaManager {
    /// Connect to `UDisks2` on the system bus (returns `None` cleanly when no system bus is available).
    #[must_use]
    pub fn start() -> Option<Self> {
        let system_bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
        let session_bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();

        Some(Self { inner: Rc::new(Inner { system_bus, session_bus }) })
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
                Ok(json!({"ejected": vol.label, "device": vol.device}))
            }
            other => Err(format!("media: unknown action {} (list, eject)", neodesk_core::pyrepr::string(other))),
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

fn send_notification(bus: &gio::DBusConnection, summary: &str, body: &str, actions: &[&str]) -> Option<u32> {
    let hints = glib::VariantDict::new(None);
    hints.insert("urgency", 1_u8);
    let action_vec: Vec<&str> = actions.to_vec();
    let params = glib::Variant::tuple_from_iter([
        glib::Variant::from("NeoDesk Drives"),
        glib::Variant::from(0_u32),
        glib::Variant::from("drive-removable-media-symbolic"),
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
