// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, About page: what this computer is (`neodesk.settings.pages.about`).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::settings::context::Desktop;
use crate::settings::controls::build::{info, text};
use crate::settings::controls::{PageSpec, Section, always, get, set};
use crate::settings::personal::backends::about::{self, Hostname};

/// The system's filesystem.
pub const ROOT: &str = "/";

/// Where the facts are read (tests point them at files of their own).
#[derive(Clone)]
pub struct Files {
    /// os-release, in order.
    pub os_release: Vec<PathBuf>,
    /// /proc/cpuinfo.
    pub cpuinfo: PathBuf,
    /// /proc/meminfo.
    pub meminfo: PathBuf,
    /// /sys/class/dmi/id.
    pub dmi: PathBuf,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            os_release: about::OS_RELEASE.iter().map(PathBuf::from).collect(),
            cpuinfo: PathBuf::from(about::CPUINFO),
            meminfo: PathBuf::from(about::MEMINFO),
            dmi: PathBuf::from(about::DMI),
        }
    }
}

/// The page (only the device name can be changed).
#[must_use]
pub fn spec(desktop: &Rc<Desktop>, hostname: Rc<Hostname>, files: Files) -> PageSpec {
    let home = desktop.dirs.home.clone();
    PageSpec::basic_only("about", "About", "help-about-symbolic", move || {
        let (named, renamed) = (Rc::clone(&hostname), Rc::clone(&hostname));
        let files = files.clone();
        let (dmi, cpuinfo, meminfo) = (files.dmi.clone(), files.cpuinfo.clone(), files.meminfo.clone());
        let os_release = files.os_release.clone();
        let home = home.clone();
        vec![
            Section::new(
                "Device",
                vec![
                    text(
                        "Device name",
                        always(move || named.get()),
                        set(move |name: String| renamed.set(&name)),
                        "",
                        "How this computer appears on networks (asks for the admin password)",
                    ),
                    info("Model", always(move || about::model_name(&dmi))),
                    info("Processor", always(move || about::cpu(&cpuinfo))),
                    info("Memory", always(move || about::memory(&meminfo))),
                ],
            ),
            Section::new(
                "Software",
                vec![
                    info(
                        "Operating system",
                        always(move || {
                            let files: Vec<&Path> = os_release.iter().map(PathBuf::as_path).collect();
                            about::os_name(&files)
                        }),
                    ),
                    info("Kernel", always(about::kernel)),
                    info("NeoDesk", always(about::version)),
                ],
            ),
            Section::new(
                "Storage",
                vec![
                    info("System", get(|| about::storage(Path::new(ROOT)))),
                    info("Home", get(move || about::storage(&home))),
                ],
            ),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::structure;

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _home) = structure::desktop();
        let hostname = Rc::new(Hostname::new(Box::new(|| Err(glib::Error::new(gio::IOErrorEnum::Failed, "no bus")))));
        let page = spec(&desktop, hostname, Files::default());
        assert_eq!(structure::render(&page), structure::golden("about"));
    }

    #[test]
    fn facts_read_as_the_reference_reads_them() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
        let write = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap_or_else(|err| panic!("{err}"));
            path
        };
        let release = write("os-release", "NAME=Arch\nPRETTY_NAME=\"Arch Linux\"\n");
        assert_eq!(about::os_name(&[dir.path().join("missing").as_path(), release.as_path()]), "Arch Linux");
        let meminfo = write("meminfo", "MemTotal:        7975612 kB\nMemFree: 1 kB\n");
        assert_eq!(about::memory(&meminfo), "7.6 GiB");
        assert_eq!(about::memory(&dir.path().join("none")), "Unknown");
        std::fs::create_dir(dir.path().join("dmi")).unwrap_or_else(|err| panic!("{err}"));
        write("dmi/sys_vendor", "Apple Inc.\n");
        write("dmi/product_name", "MacBookAir8,2\n");
        assert_eq!(about::model_name(&dir.path().join("dmi")), "Apple Inc. MacBookAir8,2");
        assert_eq!(about::model_name(&dir.path().join("none")), "Unknown");
        assert_eq!(about::static_name("  Randy's Mac Air! "), "randy-s-mac-air");
        assert_eq!(about::static_name("---"), "localhost");
    }
}
