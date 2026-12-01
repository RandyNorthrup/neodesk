// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! udisks2 on the system bus (PROP-04, OPS-38): a drive's label and its format. Every call lets polkit ask for the
//! password (`ALLOW_INTERACTIVE_AUTHORIZATION`); nothing runs as root in this process, and what polkit refuses comes
//! back as udisks2's own message.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::format::{
    self, BLOCK_INTERFACE, Choices, FILESYSTEM_INTERFACE, FORMAT_METHOD, MANAGER_INTERFACE, MANAGER_PATH, UDISKS_NAME,
};

/// A format writes the whole drive when it is not quick: it takes as long as it takes (`G_MAXINT`: no timeout).
const NO_TIMEOUT: i32 = i32::MAX;
/// The other calls answer at once, or once polkit has had its answer: D-Bus' own default.
const DEFAULT_TIMEOUT: i32 = -1;
const NOT_MOUNTED: &str = "org.freedesktop.UDisks2.Error.NotMounted";

/// A failure, in udisks2's or D-Bus' words (the remote error's name taken off).
fn message(mut error: glib::Error) -> String {
    gio::DBusError::strip_remote_error(&mut error);
    error.message().to_owned()
}

async fn call(
    bus: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    arguments: &glib::Variant,
    timeout: i32,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(UDISKS_NAME),
        path,
        interface,
        method,
        Some(arguments),
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        timeout,
    )
    .await
}

/// udisks2's object for the block device at `device`.
async fn object_of(bus: &gio::DBusConnection, device: &Path) -> Result<String, String> {
    let found = call(
        bus,
        MANAGER_PATH,
        MANAGER_INTERFACE,
        "ResolveDevice",
        &format::resolve_arguments(device),
        DEFAULT_TIMEOUT,
    )
    .await
    .map_err(message)?;
    let (objects,): (Vec<glib::variant::ObjectPath>,) =
        found.get().ok_or_else(|| "udisks2 answered ResolveDevice with something else".to_owned())?;
    objects
        .first()
        .map(|path| path.as_str().to_owned())
        .ok_or_else(|| format!("udisks2 does not know {}", device.display()))
}

async fn system_bus() -> Result<gio::DBusConnection, String> {
    gio::bus_get_future(gio::BusType::System).await.map_err(message)
}

/// Give the filesystem on `device` the label `label` (`Filesystem.SetLabel`).
///
/// # Errors
/// The system bus or udisks2 is not there, polkit refused, or the filesystem took no such label.
pub async fn set_label(device: PathBuf, label: String, home: PathBuf) -> Result<(), String> {
    beside_the_system(&device, &home, crate::strings::LABEL_SYSTEM_DISK)?;
    let bus = system_bus().await?;
    let object = object_of(&bus, &device).await?;
    let no_options: std::collections::BTreeMap<String, glib::Variant> = std::collections::BTreeMap::new();
    call(&bus, &object, FILESYSTEM_INTERFACE, "SetLabel", &(label, no_options).to_variant(), DEFAULT_TIMEOUT)
        .await
        .map(|_| ())
        .map_err(message)
}

/// Nothing is asked of udisks2 for a device on the disk the running system is on (`refused` says so), nor for one
/// that cannot be read as a device (nothing is known of its disk): the owner's rule (2026-11-30), kept here, where
/// every change to a drive goes, whatever the page did before.
fn beside_the_system(device: &Path, home: &Path, refused: &str) -> Result<(), String> {
    match neodesk_explorer_core::drives::on_system_disk(device, home) {
        Ok(false) => Ok(()),
        Ok(true) => Err(refused.to_owned()),
        Err(why) => Err(format!("{}: {why}", device.display())),
    }
}

/// What a format came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Formatted {
    /// It was formatted.
    Done,
    /// The file system needs a program that is not installed (its name).
    Needs(String),
    /// It failed (why).
    Failed(String),
}

/// Format `device` as `choices` say: the file system's program checked (`Manager.CanFormat`), the filesystem
/// unmounted (`Filesystem.Unmount`; one that is not mounted is fine), then `Block.Format`.
pub async fn format(device: PathBuf, choices: Choices, home: PathBuf) -> Formatted {
    if let Err(why) = beside_the_system(&device, &home, crate::strings::FORMAT_SYSTEM_DISK) {
        return Formatted::Failed(why);
    }
    match format_steps(&device, &choices).await {
        Ok(None) => Formatted::Done,
        Ok(Some(program)) => Formatted::Needs(program),
        Err(why) => Formatted::Failed(why),
    }
}

async fn format_steps(device: &Path, choices: &Choices) -> Result<Option<String>, String> {
    let bus = system_bus().await?;
    let kind = choices.file_system.udisks_type();
    let can = call(&bus, MANAGER_PATH, MANAGER_INTERFACE, "CanFormat", &(kind,).to_variant(), DEFAULT_TIMEOUT)
        .await
        .map_err(message)?;
    let ((available, program),): ((bool, String),) =
        can.get().ok_or_else(|| "udisks2 answered CanFormat with something else".to_owned())?;
    if !available {
        return Ok(Some(program));
    }
    let object = object_of(&bus, device).await?;
    let no_options: std::collections::BTreeMap<String, glib::Variant> = std::collections::BTreeMap::new();
    if let Err(error) =
        call(&bus, &object, FILESYSTEM_INTERFACE, "Unmount", &(no_options,).to_variant(), DEFAULT_TIMEOUT).await
        && gio::DBusError::remote_error(&error).as_deref() != Some(NOT_MOUNTED)
        && !error.matches(gio::DBusError::UnknownMethod)
        && !error.matches(gio::DBusError::UnknownInterface)
    {
        return Err(message(error)); // a filesystem in use stays as it is (no filesystem at all: nothing to unmount)
    }
    let arguments = format::format_arguments(choices, format::sector_size(device));
    call(&bus, &object, BLOCK_INTERFACE, FORMAT_METHOD, &arguments, NO_TIMEOUT).await.map_err(message)?;
    Ok(None)
}
