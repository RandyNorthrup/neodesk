// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Facts about this computer for the About page (from /proc, /sys, os-release and systemd-hostnamed)
//! (`neodesk.settings.backends.about`).

use std::path::Path;
use std::time::Duration;

use gio::prelude::*;

use crate::settings::controls::{Res, SettingError};
use crate::settings::tools;

/// systemd-hostnamed.
pub const HOSTNAMED: (&str, &str, &str) =
    ("org.freedesktop.hostname1", "/org/freedesktop/hostname1", "org.freedesktop.hostname1");
/// Setting the name may wait for the administrator password.
pub const DBUS_TIMEOUT: Duration = Duration::from_secs(60);
const KIB: f64 = 1024.0;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
/// hostnamed's limit for the static name.
pub const MAX_NAME: usize = 64;
/// Where the operating system describes itself.
pub const OS_RELEASE: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];
/// The processor and memory.
pub const CPUINFO: &str = "/proc/cpuinfo";
/// Installed memory.
pub const MEMINFO: &str = "/proc/meminfo";
/// The vendor and product.
pub const DMI: &str = "/sys/class/dmi/id";

fn first_line_with(path: &Path, prefix: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    String::from_utf8_lossy(&bytes).lines().find(|line| line.starts_with(prefix)).map(str::to_owned)
}

fn uname() -> Option<nix::sys::utsname::UtsName> {
    nix::sys::utsname::uname().ok()
}

/// `PRETTY_NAME` from os-release (`platform.system()` without one).
#[must_use]
pub fn os_name(files: &[&Path]) -> String {
    for path in files {
        if let Some(line) = first_line_with(path, "PRETTY_NAME=").filter(|l| !l.is_empty()) {
            let value = line.split_once('=').map_or("", |(_, v)| v);
            return neodesk_core::pyrepr::strip(value).trim_matches('"').to_owned();
        }
    }
    uname().map_or_default(|u| u.sysname().to_string_lossy().into_owned())
}

fn clean_cpu_model(raw: &str) -> String {
    let cleaned = raw.replace("(R)", "").replace("(TM)", "").replace(" CPU @", " @");
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Processor model and logical core count.
#[must_use]
pub fn cpu(cpuinfo: &Path) -> String {
    // platform.processor() is "" on Linux
    let model = first_line_with(cpuinfo, "model name").map_or_else(
        || "Unknown processor".to_owned(),
        |line| clean_cpu_model(neodesk_core::pyrepr::strip(line.split_once(':').map_or("", |(_, v)| v))),
    );
    format!("{model} × {}", cpu_count())
}

/// `os.cpu_count() or 1`: the processors online.
fn cpu_count() -> i64 {
    nix::unistd::sysconf(nix::unistd::SysconfVar::_NPROCESSORS_ONLN)
        .ok()
        .flatten()
        .filter(|n| *n > 0)
        .map_or(1, i64::from)
}

/// Installed memory.
#[must_use]
#[allow(clippy::cast_precision_loss)] // kibibytes of memory, far below 2^52
pub fn memory(meminfo: &Path) -> String {
    let Some(line) = first_line_with(meminfo, "MemTotal:") else { return "Unknown".to_owned() };
    let kib: i64 = line.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
    format!("{:.1} GiB", kib as f64 * KIB / GIB)
}

/// Vendor and product from DMI.
#[must_use]
pub fn model_name(dmi: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for name in ["sys_vendor", "product_name"] {
        let Ok(text) = std::fs::read_to_string(dmi.join(name)) else { continue };
        let value = neodesk_core::pyrepr::strip(&text).to_owned();
        if !value.is_empty() && !parts.contains(&value) {
            parts.push(value);
        }
    }
    if parts.is_empty() { "Unknown".to_owned() } else { parts.join(" ") }
}

/// Used and total space of the filesystem holding `path`.
///
/// # Errors
/// The filesystem cannot be read (the Python page let that error through to GTK; here it is the row's message).
#[allow(clippy::cast_precision_loss)] // bytes of storage, shown in whole GiB
pub fn storage(path: &Path) -> Res<String> {
    let stat = nix::sys::statvfs::statvfs(path).map_err(|err| SettingError(format!("{}: {err}", path.display())))?;
    let block = stat.fragment_size() as f64;
    let total = stat.blocks() as f64 * block;
    let used = (stat.blocks() - stat.blocks_free()) as f64 * block;
    Ok(format!("{:.0} GiB used of {:.0} GiB", used / GIB, total / GIB))
}

/// Kernel release.
#[must_use]
pub fn kernel() -> String {
    uname().map_or_default(|u| u.release().to_string_lossy().into_owned())
}

/// NeoDesk's version.
#[must_use]
pub fn version() -> String {
    crate::shell::VERSION.to_owned()
}

fn node() -> String {
    uname().map_or_default(|u| u.nodename().to_string_lossy().into_owned())
}

/// The device name through systemd-hostnamed (changing it asks polkit).
pub struct Hostname {
    bus: Box<dyn Fn() -> Result<gio::DBusConnection, glib::Error>>,
}

impl Default for Hostname {
    fn default() -> Self {
        Self::new(Box::new(|| gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)))
    }
}

impl Hostname {
    /// The device name on `bus` (tests pass a private one).
    #[must_use]
    pub fn new(bus: Box<dyn Fn() -> Result<gio::DBusConnection, glib::Error>>) -> Self {
        Self { bus }
    }

    fn proxy(&self) -> Result<gio::DBusProxy, glib::Error> {
        let (name, path, interface) = HOSTNAMED;
        gio::DBusProxy::new_sync(
            &(self.bus)()?,
            gio::DBusProxyFlags::NONE,
            None,
            Some(name),
            path,
            interface,
            gio::Cancellable::NONE,
        )
    }

    /// The pretty name if set, else the hostname.
    #[must_use]
    pub fn get(&self) -> String {
        let Ok(proxy) = self.proxy() else { return node() };
        for property in ["PrettyHostname", "Hostname"] {
            if let Some(value) = proxy.cached_property(property).and_then(|v| v.str().map(str::to_owned))
                && !value.is_empty()
            {
                return value;
            }
        }
        node()
    }

    /// Set the pretty name (and a matching static hostname).
    ///
    /// # Errors
    /// The name is empty or too long, or hostnamed refused.
    pub fn set(&self, name: &str) -> Res<()> {
        let name = neodesk_core::pyrepr::strip(name);
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(SettingError::new("the device name must be 1 to 64 characters"));
        }
        let fixed = static_name(name);
        let failed =
            |err: &glib::Error| SettingError(format!("the device name was not changed: {}", tools::plain(err)));
        let proxy = self.proxy().map_err(|err| failed(&err))?;
        for (method, value) in [("SetPrettyHostname", name), ("SetStaticHostname", fixed.as_str())] {
            #[allow(clippy::cast_possible_truncation)] // a minute, in milliseconds
            proxy
                .call_sync(
                    method,
                    Some(&(value, true).to_variant()),
                    gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                    DBUS_TIMEOUT.as_millis() as i32,
                    gio::Cancellable::NONE,
                )
                .map_err(|err| failed(&err))?;
        }
        Ok(())
    }
}

/// The static hostname a pretty `name` gives (what [`Hostname::set`] sends with it), for the conformance cases.
#[must_use]
pub fn static_name(name: &str) -> String {
    let lowered: String = neodesk_core::pyrepr::strip(name)
        .to_lowercase()
        .chars()
        .map(|ch| if ch.is_alphanumeric() { ch } else { '-' })
        .collect();
    let stripped = lowered.trim_matches('-');
    if stripped.is_empty() { "localhost".to_owned() } else { stripped.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_cpu_model_strips_trademark_noise_to_stay_single_line() {
        let xeon = clean_cpu_model("Intel(R) Xeon(R) Platinum 8370C CPU @ 2.80GHz");
        assert_eq!(xeon, "Intel Xeon Platinum 8370C @ 2.80GHz");
        assert!(xeon.len() + " × 4".len() <= 44);
        assert_eq!(clean_cpu_model("Intel(R) Core(TM) i5-8210Y CPU @ 1.60GHz"), "Intel Core i5-8210Y @ 1.60GHz");
        assert_eq!(clean_cpu_model("AMD EPYC 7763 64-Core Processor"), "AMD EPYC 7763 64-Core Processor");
    }
}
