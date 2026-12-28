// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Which package installed an app, how big it is, and whether it may be uninstalled.
//!
//! Arch packages are looked up with pacman (one query for all desktop files, one for all sizes); Flatpak apps are
//! recognised by where their desktop entry lives.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use fancy_regex::Regex;
use neodesk_core::helper::{self, HelperError, StatusRunner};
use neodesk_core::{process, pyrepr};

/// pacman.
pub const PACMAN: &str = "/usr/bin/pacman";
/// Flatpak.
pub const FLATPAK: &str = "/usr/bin/flatpak";
/// pacman's queries are given this long.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// Where Flatpak exports its apps' desktop entries.
pub const FLATPAK_EXPORT: &str = "/flatpak/exports/share/applications/";

/// Where an app came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// An official repository package.
    Repository,
    /// AUR or locally built.
    Foreign,
    /// A Flatpak.
    Flatpak,
    /// A Windows application installed via NeoDesk compatibility support.
    Windows,
    /// An Android application installed via NeoDesk compatibility support.
    Android,
    /// A desktop file no package owns.
    Unknown,
}

/// What installed an app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    /// Where it came from.
    pub source: Source,
    /// Its package (or Flatpak id).
    pub package: Option<String>,
    /// Its installed size.
    pub size_bytes: Option<u64>,
    /// Removing it would break the system or NeoDesk.
    pub system: bool,
}

impl PackageInfo {
    /// Whether Uninstall is offered.
    #[must_use]
    pub fn removable(&self) -> bool {
        !self.system
            && matches!(
                self.source,
                Source::Repository | Source::Foreign | Source::Flatpak | Source::Windows | Source::Android
            )
    }
}

/// Runs a query and gives its output (or why it could not run).
pub type Run<'a> = &'a dyn Fn(&[String]) -> Result<String, String>;

/// Run `argv` and return what it printed.
///
/// # Errors
/// It could not start or did not finish in time.
pub fn run(argv: &[String]) -> Result<String, String> {
    process::run(argv, TIMEOUT).map(|out| out.stdout).map_err(|err| err.python_message(argv, TIMEOUT))
}

fn size_unit(unit: &str) -> Option<u64> {
    Some(match unit {
        "B" => 1,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => return None,
    })
}

/// `"318.42 MiB"` → bytes.
#[must_use]
pub fn parse_size(text: &str) -> Option<u64> {
    let parts: Vec<&str> = neodesk_indexer::store::words(text);
    let [number, unit] = parts.as_slice() else { return None };
    let value: f64 = number.replace('_', "").parse().ok().filter(|_| !number.starts_with('_'))?;
    #[allow(clippy::cast_precision_loss)] // a unit is at most 2^40, exact in a double
    let unit = size_unit(unit)? as f64;
    let bytes = (value * unit).trunc();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a package size, checked positive
    (bytes.is_finite() && bytes >= 0.0).then_some(bytes as u64)
}

fn field_pattern() -> Option<Regex> {
    Regex::new(r"^(?P<key>[A-Za-z ]+?)\s*:\s(?P<value>.*)$").ok()
}

fn owner_pattern() -> Option<Regex> {
    Regex::new(r"^(?P<path>/\S.*?) is owned by (?P<pkg>\S+) (?P<version>\S+)$").ok()
}

/// `pacman -Qi` output → {package: {field: value}}.
#[must_use]
pub fn parse_info(text: &str) -> HashMap<String, HashMap<String, String>> {
    let mut packages = HashMap::new();
    let mut current: HashMap<String, String> = HashMap::new();
    let Some(field) = field_pattern() else { return packages };
    for line in pyrepr::splitlines(text) {
        if let Ok(Some(found)) = field.captures(line) {
            let key = found.name("key").map_or("", |m| m.as_str());
            let value = found.name("value").map_or("", |m| m.as_str());
            current.insert(key.to_owned(), pyrepr::strip(value).to_owned());
        } else if pyrepr::strip(line).is_empty() && !current.is_empty() {
            if let Some(name) = current.get("Name").cloned() {
                packages.insert(name, std::mem::take(&mut current));
            }
            current.clear();
        }
    }
    if let Some(name) = current.get("Name").filter(|n| !n.is_empty()).cloned() {
        packages.insert(name, current);
    }
    packages
}

/// `neodesk-compat` binary used to uninstall Windows and Android apps.
pub const COMPAT: &str = "neodesk-compat";

/// Sum an isolated Windows app's own files without counting the shared `drive_c/windows` runtime
/// environment or following symlinks (`dosdevices`, user-folder links), using a generous recursion limit
/// so deep application trees are measured accurately (`#124`).
fn windows_app_size_bytes(app_dir: &std::path::Path) -> u64 {
    fn walk(dir: &std::path::Path, depth: u8, in_drive_c: bool) -> u64 {
        if depth == 0 {
            return 0;
        }
        let Ok(read) = std::fs::read_dir(dir) else { return 0 };
        let mut total = 0_u64;
        for entry in read.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if name_str.eq_ignore_ascii_case("dosdevices") {
                    continue;
                }
                if in_drive_c && name_str.eq_ignore_ascii_case("windows") {
                    continue;
                }
                let child_in_drive_c = name_str.eq_ignore_ascii_case("drive_c");
                total = total.saturating_add(walk(&entry.path(), depth - 1, child_in_drive_c));
            } else if ft.is_file()
                && let Ok(meta) = entry.metadata()
            {
                total = total.saturating_add(meta.len());
            }
        }
        total
    }
    walk(app_dir, 32, false)
}

fn compat_desktop_info(path: &str, basename: &str) -> Option<(Source, String, Option<u64>)> {
    if let Some(app_id) = basename.strip_prefix("neodesk-win-").and_then(|s| s.strip_suffix(".desktop"))
        && !app_id.is_empty()
    {
        let size = neodesk_core::paths::resolve().ok().and_then(|dirs| {
            let pfx = dirs.data_home.join("neodesk/compat/windows").join(app_id);
            pfx.is_dir().then(|| windows_app_size_bytes(&pfx))
        });
        return Some((Source::Windows, app_id.to_owned(), size));
    }
    if let Some(pkg) = basename.strip_prefix("neodesk-android-").and_then(|s| s.strip_suffix(".desktop"))
        && !pkg.is_empty()
    {
        return Some((Source::Android, pkg.to_owned(), None));
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut compat_kind: Option<&str> = None;
    let mut app_id: Option<&str> = None;
    let mut exec_line: Option<&str> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("X-NeoDesk-Compat=") {
            compat_kind = Some(v.trim());
        } else if let Some(v) = t.strip_prefix("X-NeoDesk-Compat-Platform=") {
            compat_kind = Some(v.trim());
        } else if let Some(v) = t.strip_prefix("X-NeoDesk-AppId=") {
            app_id = Some(v.trim());
        } else if let Some(v) = t.strip_prefix("Exec=") {
            exec_line = Some(v.trim());
        }
    }
    if compat_kind.is_some_and(|k| k.eq_ignore_ascii_case("windows")) {
        let id = app_id
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                exec_line.and_then(|ex| {
                    let tokens: Vec<&str> = ex.split_whitespace().collect();
                    tokens
                        .windows(2)
                        .find_map(|w| (w[0] == "--launch").then_some(w[1].trim_matches(['"', '\'']).to_owned()))
                })
            })
            .unwrap_or_else(|| basename.strip_suffix(".desktop").unwrap_or(basename).to_owned());
        let size = neodesk_core::paths::resolve().ok().and_then(|dirs| {
            let pfx = dirs.data_home.join("neodesk/compat/windows").join(&id);
            pfx.is_dir().then(|| windows_app_size_bytes(&pfx))
        });
        return Some((Source::Windows, id, size));
    }
    if compat_kind.is_some_and(|k| k.eq_ignore_ascii_case("android")) {
        let pkg = app_id
            .filter(|s| !s.is_empty())
            .map_or_else(|| basename.strip_suffix(".desktop").unwrap_or(basename).to_owned(), str::to_owned);
        return Some((Source::Android, pkg, None));
    }
    None
}

/// [`PackageInfo`] for each desktop file path.
///
/// # Errors
/// A pacman query could not run (the Python implementation then had no package details at all).
pub fn catalogue(files: &[String], run: Run<'_>) -> Result<HashMap<String, PackageInfo>, String> {
    let mut owners: HashMap<String, String> = HashMap::new();
    let mut compat_map: HashMap<String, (Source, String, Option<u64>)> = HashMap::new();
    let mut native: Vec<&String> = Vec::new();
    for path in files {
        if path.contains(FLATPAK_EXPORT) {
            continue;
        }
        let basename = path.rsplit('/').next().unwrap_or(path);
        if let Some(info) = compat_desktop_info(path, basename) {
            compat_map.insert(path.clone(), info);
        } else {
            native.push(path);
        }
    }
    if !native.is_empty() {
        let mut argv = vec![PACMAN.to_owned(), "-Qo".to_owned()];
        argv.extend(native.iter().map(|f| (*f).clone()));
        let pattern = owner_pattern().ok_or("the owner pattern did not compile")?;
        for line in pyrepr::splitlines(&run(&argv)?) {
            if let Ok(Some(found)) = pattern.captures(pyrepr::strip(line)) {
                let path = found.name("path").map_or("", |m| m.as_str());
                let package = found.name("pkg").map_or("", |m| m.as_str());
                owners.insert(path.to_owned(), package.to_owned());
            }
        }
    }
    let (info, foreign) = if owners.is_empty() {
        (HashMap::new(), HashSet::new())
    } else {
        let mut argv = vec![PACMAN.to_owned(), "-Qi".to_owned()];
        argv.extend(owners.values().cloned().collect::<BTreeSet<_>>());
        let info = parse_info(&run(&argv)?);
        let listed = run(&[PACMAN.to_owned(), "-Qqm".to_owned()])?;
        let foreign: HashSet<String> = neodesk_indexer::store::words(&listed).into_iter().map(str::to_owned).collect();
        (info, foreign)
    };
    let mut result = HashMap::new();
    for path in files {
        let basename = path.rsplit('/').next().unwrap_or(path);
        let mandatory_app = helper::is_mandatory_app_id(basename);
        let found = if path.contains(FLATPAK_EXPORT) {
            let app_id = basename.strip_suffix(".desktop").unwrap_or(basename);
            PackageInfo {
                source: Source::Flatpak,
                package: Some(app_id.to_owned()),
                size_bytes: None,
                system: mandatory_app,
            }
        } else if let Some((source, pkg, size_bytes)) = compat_map.remove(path) {
            PackageInfo { source, package: Some(pkg), size_bytes, system: false }
        } else if let Some(package) = owners.get(path) {
            let fields = info.get(package);
            let size = fields.and_then(|f| f.get("Installed Size")).map_or("", String::as_str);
            PackageInfo {
                source: if foreign.contains(package) { Source::Foreign } else { Source::Repository },
                package: Some(package.clone()),
                size_bytes: parse_size(size),
                system: mandatory_app || helper::is_protected_package(package),
            }
        } else {
            PackageInfo { source: Source::Unknown, package: None, size_bytes: None, system: mandatory_app }
        };
        result.insert(path.clone(), found);
    }
    Ok(result)
}

/// The app was not removed; the message says why (refused, cancelled, failed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallError(pub String);

impl std::fmt::Display for UninstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Remove the app's package: pacman through the polkit helper, flatpak, or `neodesk-compat` for Windows/Android apps.
///
/// # Errors
/// It is not removable, the helper refused or failed, or the uninstaller failed (the message says which).
pub fn uninstall(info: &PackageInfo, run: StatusRunner<'_>) -> Result<(), UninstallError> {
    let Some(package) = info.package.as_deref().filter(|_| info.removable()) else {
        return Err(UninstallError("this app is part of the system or not installed by a package manager".to_owned()));
    };
    match info.source {
        Source::Repository | Source::Foreign => {
            helper::ask(&["remove-package", package], &format!("{package} was not removed"), run)
                .map_err(|HelperError(message)| UninstallError(message))
        }
        Source::Flatpak => {
            let argv: Vec<String> =
                [FLATPAK, "uninstall", "--noninteractive", "--", package].iter().map(|s| (*s).to_owned()).collect();
            let (code, output) =
                run(&argv).map_err(|reason| UninstallError(format!("{package} was not removed: {reason}")))?;
            if code != 0 {
                let said = pyrepr::strip(&output);
                let why = if said.is_empty() { format!("exit {code}") } else { said.to_owned() };
                return Err(UninstallError(format!("{package} was not removed: {why}")));
            }
            Ok(())
        }
        Source::Windows => {
            let argv = vec![COMPAT.to_owned(), "--uninstall".to_owned(), package.to_owned()];
            let (code, output) =
                run(&argv).map_err(|reason| UninstallError(format!("{package} was not removed: {reason}")))?;
            if code != 0 {
                let said = pyrepr::strip(&output);
                let why = if said.is_empty() { format!("exit {code}") } else { said.to_owned() };
                return Err(UninstallError(format!("{package} was not removed: {why}")));
            }
            Ok(())
        }
        Source::Android => {
            let argv = vec![COMPAT.to_owned(), "--uninstall-android".to_owned(), package.to_owned()];
            let (code, output) =
                run(&argv).map_err(|reason| UninstallError(format!("{package} was not removed: {reason}")))?;
            if code != 0 {
                let said = pyrepr::strip(&output);
                let why = if said.is_empty() { format!("exit {code}") } else { said.to_owned() };
                return Err(UninstallError(format!("{package} was not removed: {why}")));
            }
            Ok(())
        }
        Source::Unknown => {
            Err(UninstallError("this app is part of the system or not installed by a package manager".to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_as_pacman_writes_them() {
        assert_eq!(parse_size("318.42 MiB"), Some(333_887_569));
        assert_eq!(parse_size("12 B"), Some(12));
        assert_eq!(parse_size("1.5 PiB"), None);
        assert_eq!(parse_size("big"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn the_catalogue_combines_owners_sizes_and_foreign_packages() {
        let files: Vec<String> = [
            "/usr/share/applications/calc.desktop",
            "/home/u/x.desktop",
            "/var/lib/flatpak/exports/share/applications/org.App.desktop",
        ]
        .map(String::from)
        .to_vec();
        let answer = |argv: &[String]| -> Result<String, String> {
            Ok(match argv[1].as_str() {
                "-Qo" => "/usr/share/applications/calc.desktop is owned by calc 1.0-1\nerror: No package owns /home/u/x.desktop\n",
                "-Qi" => "Name            : calc\nInstalled Size  : 2.00 KiB\n\n",
                _ => "yay\n",
            }
            .to_owned())
        };
        let found = catalogue(&files, &answer).unwrap();
        assert_eq!(
            found[&files[0]],
            PackageInfo {
                source: Source::Repository,
                package: Some("calc".into()),
                size_bytes: Some(2048),
                system: false
            }
        );
        assert_eq!(found[&files[1]].source, Source::Unknown);
        assert_eq!(found[&files[2]].package.as_deref(), Some("org.App"));
        assert!(catalogue(&files, &|_| Err("no pacman".to_owned())).is_err());
    }

    #[test]
    fn system_and_unowned_apps_are_not_removable() {
        let system =
            PackageInfo { source: Source::Repository, package: Some("sddm".into()), size_bytes: None, system: true };
        assert_eq!(
            uninstall(&system, &|_| Ok((0, String::new()))).unwrap_err().0,
            "this app is part of the system or not installed by a package manager"
        );
        let flatpak =
            PackageInfo { source: Source::Flatpak, package: Some("org.App".into()), size_bytes: None, system: false };
        assert_eq!(
            uninstall(&flatpak, &|_| Ok((1, " no \n".to_owned()))).unwrap_err().0,
            "org.App was not removed: no"
        );
    }

    #[test]
    fn windows_and_android_apps_are_detected_and_removable() {
        let files = vec![
            "/home/u/.local/share/applications/neodesk-win-notepadpp.desktop".to_owned(),
            "/home/u/.local/share/applications/neodesk-android-com.spotify.music.desktop".to_owned(),
        ];
        let found = catalogue(&files, &|_| panic!("pacman should not be queried for compat desktop files")).unwrap();
        let win = &found[&files[0]];
        assert_eq!(win.source, Source::Windows);
        assert_eq!(win.package.as_deref(), Some("notepadpp"));
        assert!(win.removable());

        let android = &found[&files[1]];
        assert_eq!(android.source, Source::Android);
        assert_eq!(android.package.as_deref(), Some("com.spotify.music"));
        assert!(android.removable());

        let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let runner = |argv: &[String]| {
            calls.borrow_mut().push(argv.to_vec());
            Ok((0, String::new()))
        };
        assert_eq!(uninstall(win, &runner), Ok(()));
        assert_eq!(uninstall(android, &runner), Ok(()));
        assert_eq!(
            calls.borrow().as_slice(),
            &[
                vec!["neodesk-compat".to_owned(), "--uninstall".to_owned(), "notepadpp".to_owned()],
                vec!["neodesk-compat".to_owned(), "--uninstall-android".to_owned(), "com.spotify.music".to_owned()],
            ]
        );
    }

    #[test]
    fn windows_app_size_excludes_drive_c_windows_and_symlinks_and_counts_deep_files() {
        let tmp = tempfile::tempdir().unwrap();
        let app_dir = tmp.path().join("notepadpp");
        // Shared Windows runtime files (must be excluded)
        let win_sys = app_dir.join("pfx/drive_c/windows/system32");
        std::fs::create_dir_all(&win_sys).unwrap();
        std::fs::write(win_sys.join("shell32.dll"), vec![0_u8; 50_000]).unwrap();
        // App files deeper than 5 levels (must be counted)
        let deep = app_dir.join("pfx/drive_c/Program Files/Notepad++/plugins/a/b/c");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("plugin.dll"), vec![1_u8; 4_096]).unwrap();
        // External symlink target (must NOT be followed)
        let external = tmp.path().join("external");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("huge.bin"), vec![2_u8; 80_000]).unwrap();
        std::fs::create_dir_all(app_dir.join("pfx/dosdevices")).unwrap();
        std::os::unix::fs::symlink(&external, app_dir.join("pfx/dosdevices/z:")).unwrap();
        let users_dir = app_dir.join("pfx/drive_c/users/u");
        std::fs::create_dir_all(&users_dir).unwrap();
        std::os::unix::fs::symlink(&external, users_dir.join("Desktop")).unwrap();

        assert_eq!(windows_app_size_bytes(&app_dir), 4_096);
    }
}
