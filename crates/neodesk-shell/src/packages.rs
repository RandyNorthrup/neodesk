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
        !self.system && matches!(self.source, Source::Repository | Source::Foreign | Source::Flatpak)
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

/// Python's `str.splitlines()`.
fn splitlines(text: &str) -> Vec<&str> {
    let breaks = |c: char| {
        matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}')
    };
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if breaks(c) {
            lines.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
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
    for line in splitlines(text) {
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

/// [`PackageInfo`] for each desktop file path.
///
/// # Errors
/// A pacman query could not run (the Python implementation then had no package details at all).
pub fn catalogue(files: &[String], run: Run<'_>) -> Result<HashMap<String, PackageInfo>, String> {
    let mut owners: HashMap<String, String> = HashMap::new();
    let native: Vec<&String> = files.iter().filter(|f| !f.contains(FLATPAK_EXPORT)).collect();
    if !native.is_empty() {
        let mut argv = vec![PACMAN.to_owned(), "-Qo".to_owned()];
        argv.extend(native.iter().map(|f| (*f).clone()));
        let pattern = owner_pattern().ok_or("the owner pattern did not compile")?;
        for line in splitlines(&run(&argv)?) {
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
        let found = if path.contains(FLATPAK_EXPORT) {
            let name = path.rsplit('/').next().unwrap_or(path);
            let app_id = name.strip_suffix(".desktop").unwrap_or(name);
            PackageInfo { source: Source::Flatpak, package: Some(app_id.to_owned()), size_bytes: None, system: false }
        } else if let Some(package) = owners.get(path) {
            let fields = info.get(package);
            let size = fields.and_then(|f| f.get("Installed Size")).map_or("", String::as_str);
            PackageInfo {
                source: if foreign.contains(package) { Source::Foreign } else { Source::Repository },
                package: Some(package.clone()),
                size_bytes: parse_size(size),
                system: helper::PROTECTED.contains(&package.as_str()),
            }
        } else {
            PackageInfo { source: Source::Unknown, package: None, size_bytes: None, system: false }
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

/// Remove the app's package: pacman through the polkit helper (asks for the admin password), or flatpak.
///
/// # Errors
/// It is not removable, the helper refused or failed, or flatpak failed (the message says which).
pub fn uninstall(info: &PackageInfo, run: StatusRunner<'_>) -> Result<(), UninstallError> {
    let Some(package) = info.package.as_deref().filter(|_| info.removable()) else {
        return Err(UninstallError("this app is part of the system or not installed by a package manager".to_owned()));
    };
    if info.source != Source::Flatpak {
        return helper::ask(&["remove-package", package], &format!("{package} was not removed"), run)
            .map_err(|HelperError(message)| UninstallError(message));
    }
    let argv: Vec<String> =
        [FLATPAK, "uninstall", "--noninteractive", "--", package].iter().map(|s| (*s).to_owned()).collect();
    let (code, output) = run(&argv).map_err(|reason| UninstallError(format!("{package} was not removed: {reason}")))?;
    if code != 0 {
        let said = pyrepr::strip(&output);
        let why = if said.is_empty() { format!("exit {code}") } else { said.to_owned() };
        return Err(UninstallError(format!("{package} was not removed: {why}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_read_as_pacman_writes_them() {
        assert_eq!(parse_size("318.42 MiB"), Some(333_888_798));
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
}
