// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! System D-Bus hardware availability probe for `fprintd` (`net.reactivated.Fprint`).

use std::path::Path;
use std::time::Duration;

use neodesk_core::biometric::{
    BiometricKind, BiometricStatus, TOUCHID_STATUS_PATH, classify_biometric_kind, read_dmi_vendor,
    read_touchid_status_locked,
};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::dbus;

const FPRINT_BUS: &str = "net.reactivated.Fprint";
const FPRINT_MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const FPRINT_MANAGER: &str = "net.reactivated.Fprint.Manager";
const FPRINT_DEVICE: &str = "net.reactivated.Fprint.Device";
const DBUS_PROPS: &str = "org.freedesktop.DBus.Properties";
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

async fn read_device_name(bus: &zbus::Connection, device: &str) -> String {
    dbus::call_for::<_, (OwnedValue,)>(
        bus,
        (FPRINT_BUS, device, DBUS_PROPS, "Get"),
        &(FPRINT_DEVICE, "name"),
        PROBE_TIMEOUT,
    )
    .await
    .ok()
    .and_then(|(v,)| String::try_from(v).ok())
    .unwrap_or_default()
}

/// Probe whether a fingerprint reader exists on this host via System D-Bus (`fprintd`).
pub async fn probe_device_kind() -> BiometricKind {
    let Ok(bus) = dbus::connect(zbus::Address::system()).await else {
        return BiometricKind::None;
    };
    let Ok((device_path,)) = dbus::call_for::<_, (OwnedObjectPath,)>(
        &bus,
        (FPRINT_BUS, FPRINT_MANAGER_PATH, FPRINT_MANAGER, "GetDefaultDevice"),
        &(),
        PROBE_TIMEOUT,
    )
    .await
    else {
        return BiometricKind::None;
    };
    let name = read_device_name(&bus, device_path.as_str()).await;
    let dmi = read_dmi_vendor();
    let has_t2_file = Path::new(TOUCHID_STATUS_PATH).exists();
    classify_biometric_kind(&name, &dmi, has_t2_file)
}

/// Probe full biometric readiness (device presence, sensor kind, user enrollment, and T2 SEP lockout) for `username`.
pub async fn probe_user_biometric(username: &str) -> BiometricStatus {
    let Ok(bus) = dbus::connect(zbus::Address::system()).await else {
        return BiometricStatus::none();
    };
    let Ok((device_path,)) = dbus::call_for::<_, (OwnedObjectPath,)>(
        &bus,
        (FPRINT_BUS, FPRINT_MANAGER_PATH, FPRINT_MANAGER, "GetDefaultDevice"),
        &(),
        PROBE_TIMEOUT,
    )
    .await
    else {
        return BiometricStatus::none();
    };
    let device = device_path.to_string();
    let name = read_device_name(&bus, &device).await;
    let dmi = read_dmi_vendor();
    let t2_path = Path::new(TOUCHID_STATUS_PATH);
    let kind = classify_biometric_kind(&name, &dmi, t2_path.exists());
    let enrolled = if username.trim().is_empty() {
        false
    } else {
        dbus::call_for::<_, (Vec<String>,)>(
            &bus,
            (FPRINT_BUS, &device, FPRINT_DEVICE, "ListEnrolledFingers"),
            &(username,),
            PROBE_TIMEOUT,
        )
        .await
        .is_ok_and(|(fingers,)| !fingers.is_empty())
    };
    let t2_sep_locked = matches!(kind, BiometricKind::TouchId) && read_touchid_status_locked(t2_path);
    BiometricStatus { device_present: true, kind, enrolled, t2_sep_locked }
}

/// Synchronously probe whether a fingerprint reader exists on this host (for one-shot startup wizards).
#[must_use]
pub fn probe_device_kind_blocking() -> BiometricKind {
    glib::MainContext::default().block_on(probe_device_kind())
}
