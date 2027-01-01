// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Where NeoDesk keeps its files, derived only from the XDG Base Directory variables.
//!
//! The XDG spec says relative values must be ignored, so a relative `XDG_*_HOME` falls back to the spec default
//! under `$HOME`. `XDG_RUNTIME_DIR` has no safe default (sockets must be private to the user), so its absence is an
//! error rather than a fallback to a shared directory.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The folder name NeoDesk uses under each XDG base directory.
pub const APP_NAME: &str = "neodesk";
/// The config file's name, under `$XDG_CONFIG_HOME/neodesk`.
pub const CONFIG_FILE_NAME: &str = "config.toml";
/// The persisted native monitor layout file, under `$XDG_STATE_HOME/neodesk`.
pub const MONITORS_FILE_NAME: &str = "monitors.json";
/// A file NeoDesk creates: readable like any other config file (the umask still applies).
pub const NEW_FILE_MODE: u32 = 0o644;
/// What every NeoDesk socket's name ends in.
pub const SOCKET_SUFFIX: &str = ".sock";

const DEFAULTS: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", ".config"),
    ("XDG_CACHE_HOME", ".cache"),
    ("XDG_STATE_HOME", ".local/state"),
    ("XDG_DATA_HOME", ".local/share"),
];

/// A path NeoDesk cannot work without is missing from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathsError {
    /// `HOME` is unset or relative.
    HomeMissing,
    /// `XDG_RUNTIME_DIR` is unset or relative, so NeoDesk has nowhere private for its sockets.
    RuntimeDirMissing,
}

impl fmt::Display for PathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::HomeMissing => "HOME is not set to an absolute path",
            Self::RuntimeDirMissing => {
                "XDG_RUNTIME_DIR is not set to an absolute path; NeoDesk cannot create private sockets"
            }
        })
    }
}

impl std::error::Error for PathsError {}

/// Resolved XDG base directories for one environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgDirs {
    /// `$HOME`.
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME` or `~/.config`.
    pub config_home: PathBuf,
    /// `$XDG_CACHE_HOME` or `~/.cache`.
    pub cache_home: PathBuf,
    /// `$XDG_STATE_HOME` or `~/.local/state`.
    pub state_home: PathBuf,
    /// `$XDG_DATA_HOME` or `~/.local/share`.
    pub data_home: PathBuf,
    /// `$XDG_RUNTIME_DIR`, when it is set to an absolute path.
    pub runtime_dir: Option<PathBuf>,
}

impl XdgDirs {
    /// The NeoDesk config file.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_home.join(APP_NAME).join(CONFIG_FILE_NAME)
    }

    /// NeoDesk's rebuildable data (file index, favicons).
    #[must_use]
    pub fn cache_dir(&self) -> PathBuf {
        self.cache_home.join(APP_NAME)
    }

    /// NeoDesk's persistent non-config state (usage counts, favourites, pins).
    #[must_use]
    pub fn state_dir(&self) -> PathBuf {
        self.state_home.join(APP_NAME)
    }

    /// Persistent native monitor layout (`$XDG_STATE_HOME/neodesk/monitors.json`).
    #[must_use]
    pub fn monitors_file(&self) -> PathBuf {
        self.state_dir().join(MONITORS_FILE_NAME)
    }

    /// Per-user desktop entries (app overrides live here).
    #[must_use]
    pub fn applications_dir(&self) -> PathBuf {
        self.data_home.join("applications")
    }

    /// Path of the named NeoDesk socket.
    ///
    /// # Errors
    /// [`PathsError::RuntimeDirMissing`] without `XDG_RUNTIME_DIR`.
    pub fn socket(&self, name: &str) -> Result<PathBuf, PathsError> {
        let runtime = self.runtime_dir.as_ref().ok_or(PathsError::RuntimeDirMissing)?;
        Ok(runtime.join(format!("{APP_NAME}-{name}{SOCKET_SUFFIX}")))
    }
}

fn absolute(value: Option<&String>) -> Option<PathBuf> {
    let value = value.filter(|v| !v.is_empty())?;
    let path = PathBuf::from(value);
    path.is_absolute().then_some(path)
}

/// Resolve the XDG directories from `environ`.
///
/// # Errors
/// [`PathsError::HomeMissing`] when `HOME` is unset or relative.
pub fn resolve_from<S: std::hash::BuildHasher>(environ: &HashMap<String, String, S>) -> Result<XdgDirs, PathsError> {
    let home = absolute(environ.get("HOME")).ok_or(PathsError::HomeMissing)?;
    let base = |var: &str| {
        absolute(environ.get(var)).unwrap_or_else(|| {
            let default = DEFAULTS.iter().find(|(name, _)| *name == var).map_or("", |(_, rel)| rel);
            home.join(default)
        })
    };
    Ok(XdgDirs {
        config_home: base("XDG_CONFIG_HOME"),
        cache_home: base("XDG_CACHE_HOME"),
        state_home: base("XDG_STATE_HOME"),
        data_home: base("XDG_DATA_HOME"),
        runtime_dir: absolute(environ.get("XDG_RUNTIME_DIR")),
        home,
    })
}

/// Resolve the XDG directories from this process's environment.
///
/// # Errors
/// [`PathsError::HomeMissing`] when `HOME` is unset or relative.
pub fn resolve() -> Result<XdgDirs, PathsError> {
    resolve_from(&std::env::vars().collect::<HashMap<_, _>>())
}

/// Replace `path` with `text` in one step (readers see the old file or the new one), creating its folder.
///
/// # Errors
/// Any I/O error creating the folder, writing the temporary file or renaming it over `path`.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    // A symlink is written through: the link stays (dotfiles managed by a tool such as stow keep working).
    let target = if path.is_symlink() { fs::canonicalize(path)? } else { path.to_path_buf() };
    let folder = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(folder)?;
    // A replaced file keeps its mode; a new one gets a config file's usual mode (the umask still applies).
    let mode = match fs::metadata(&target) {
        Ok(existing) => Some(existing.permissions().mode() & 0o7777),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    let (temporary, mut file) = tempfile_in(folder)?;
    file.write_all(text.as_bytes())?;
    if let Some(mode) = mode {
        file.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, &target)
}

/// Atomically create `path` with `text` only if `path` does not already exist.
///
/// Returns `Ok(true)` when this call created `path`, or `Ok(false)` when another writer created it
/// concurrently (never clobbering the concurrent writer's content).
///
/// # Errors
/// Any I/O error other than `AlreadyExists` while creating the folder, temporary file, or link.
pub fn write_if_missing(path: &Path, text: &str) -> io::Result<bool> {
    let folder = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(folder)?;
    let (temporary, mut file) = tempfile_in(folder)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    let link_res = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    match link_res {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) if err.kind() == io::ErrorKind::Unsupported || err.kind() == io::ErrorKind::PermissionDenied => {
            // Fallback for filesystems without hard links (e.g. FAT): O_CREAT|O_EXCL never clobbers.
            match fs::OpenOptions::new().write(true).create_new(true).mode(NEW_FILE_MODE).open(path) {
                Ok(mut f) => {
                    f.write_all(text.as_bytes())?;
                    f.sync_all()?;
                    Ok(true)
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                Err(e) => Err(e),
            }
        }
        Err(err) => Err(err),
    }
}

/// A new file next to the target (same filesystem, so the rename is atomic), named like Python's `.neodesk-*`.
fn tempfile_in(folder: &Path) -> io::Result<(PathBuf, fs::File)> {
    let pid = std::process::id();
    for attempt in 0u32..1000 {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let candidate = folder.join(format!(".neodesk-{pid}-{nanos:x}-{attempt}"));
        match fs::OpenOptions::new().write(true).create_new(true).mode(NEW_FILE_MODE).open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free temporary file name"))
}

/// Standard personal user folders provisioned automatically for every NeoDesk account.
pub const STANDARD_USER_DIRS: [&str; 9] =
    ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Videos", "Saved Games", "Public", "Templates"];

/// Standard `$HOME/.config/user-dirs.dirs` written when a user does not yet have one.
pub const DEFAULT_USER_DIRS_FILE: &str = "\
XDG_DESKTOP_DIR=\"$HOME/Desktop\"
XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"
XDG_TEMPLATES_DIR=\"$HOME/Templates\"
XDG_PUBLICSHARE_DIR=\"$HOME/Public\"
XDG_DOCUMENTS_DIR=\"$HOME/Documents\"
XDG_MUSIC_DIR=\"$HOME/Music\"
XDG_PICTURES_DIR=\"$HOME/Pictures\"
XDG_VIDEOS_DIR=\"$HOME/Videos\"
";

/// Ensure `~/.config/gtk-4.0/settings.ini` sets `gtk-font-rendering=manual` (without overriding an
/// explicit user preference) so small GTK 4 text never clips its top pixel row at 100% scale (`#159`).
pub fn ensure_gtk4_font_rendering_setting(config_home: &Path) {
    let ini_path = config_home.join("gtk-4.0/settings.ini");
    if let Ok(existing) = fs::read_to_string(&ini_path) {
        if existing.lines().any(|line| line.trim_start().starts_with("gtk-font-rendering")) {
            return;
        }
        let mut updated = String::with_capacity(existing.len() + 48);
        let mut inserted = false;
        for line in existing.lines() {
            updated.push_str(line);
            updated.push('\n');
            if !inserted && line.trim() == "[Settings]" {
                updated.push_str("gtk-font-rendering=manual\n");
                inserted = true;
            }
        }
        if !inserted {
            if !updated.is_empty() && !updated.ends_with("\n\n") {
                updated.push('\n');
            }
            updated.push_str("[Settings]\ngtk-font-rendering=manual\n");
        }
        let _ = write_atomic(&ini_path, &updated);
    } else {
        let default_ini = "[Settings]\ngtk-application-prefer-dark-theme=1\ngtk-icon-theme-name=Win11-dark\ngtk-font-name=Selawik 10\ngtk-font-rendering=manual\ngtk-hint-font-metrics=1\n";
        let _ = write_atomic(&ini_path, default_ini);
    }
}

/// Ensure all standard NeoDesk user folders (`Desktop`, `Documents`, `Downloads`, `Music`,
/// `Pictures`, `Videos`, `Saved Games`, `Public`, `Templates`), `~/.config/user-dirs.dirs`,
/// and GTK 4 manual font rendering exist under `home`. Non-destructive: existing directories
/// and custom user settings stay untouched.
pub fn ensure_standard_user_dirs(home: &Path) {
    for dir in STANDARD_USER_DIRS {
        let _ = fs::create_dir_all(home.join(dir));
    }
    let user_dirs = home.join(".config/user-dirs.dirs");
    if !user_dirs.exists() {
        let _ = write_atomic(&user_dirs, DEFAULT_USER_DIRS_FILE);
    }
    ensure_gtk4_font_rendering_setting(&home.join(".config"));
}

/// Delete the folder `path` and all that is in it. Links are deleted, not followed. A folder that isn't there is fine.
///
/// Archives of Windows apps have folders and files that are read-only. Windows lets one add to such a folder and delete
/// from it, Linux doesn't: if deleting stops at one, its owner gets the right to write back first.
///
/// # Errors
/// Something in it can't be deleted, because it belongs to somebody else for example.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    let deleted = match fs::remove_dir_all(path) {
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            unlock_folders(path);
            fs::remove_dir_all(path)
        }
        deleted => deleted,
    };
    match deleted {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        deleted => deleted,
    }
}

/// Give the owner of `folder` and of the folders in it all rights to them.
fn unlock_folders(folder: &Path) {
    let Ok(found) = fs::symlink_metadata(folder) else { return };
    if !found.is_dir() {
        return;
    }
    let mode = found.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = fs::set_permissions(folder, fs::Permissions::from_mode(mode | 0o700));
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            unlock_folders(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_with_read_only_folders_is_deleted_and_links_are_not_followed() {
        let scratch = tempfile::tempdir().unwrap();
        let (tree, outside) = (scratch.path().join("tree"), scratch.path().join("outside"));
        fs::create_dir_all(tree.join("app/lang")).unwrap();
        fs::create_dir(&outside).unwrap();
        for file in [tree.join("app/setup.exe"), tree.join("app/lang/en.txt"), outside.join("mine.txt")] {
            fs::write(&file, "x").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
        }
        std::os::unix::fs::symlink(&outside, tree.join("app/link")).unwrap();
        for folder in [tree.join("app/lang"), tree.join("app"), tree.clone(), outside.clone()] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        }
        remove_tree(&tree).unwrap();
        assert!(!tree.exists());
        assert!(outside.join("mine.txt").exists(), "what a link leads to stays");
        assert_eq!(fs::metadata(&outside).unwrap().permissions().mode() & 0o777, 0o555, "as it was");
        remove_tree(&tree).unwrap(); // nothing there
        fs::set_permissions(outside, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn defaults_follow_the_xdg_spec() {
        let dirs = resolve_from(&env(&[("HOME", "/home/u")])).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(dirs.config_home, PathBuf::from("/home/u/.config"));
        assert_eq!(dirs.cache_home, PathBuf::from("/home/u/.cache"));
        assert_eq!(dirs.state_home, PathBuf::from("/home/u/.local/state"));
        assert_eq!(dirs.data_home, PathBuf::from("/home/u/.local/share"));
        assert_eq!(dirs.runtime_dir, None);
        assert_eq!(dirs.config_file(), PathBuf::from("/home/u/.config/neodesk/config.toml"));
        assert_eq!(dirs.socket("warm"), Err(PathsError::RuntimeDirMissing));
    }

    #[test]
    fn relative_values_are_ignored_and_absolute_ones_used() {
        let dirs = resolve_from(&env(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "relative/cfg"),
            ("XDG_CACHE_HOME", "/var/cache/u"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]))
        .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(dirs.config_home, PathBuf::from("/home/u/.config"));
        assert_eq!(dirs.cache_home, PathBuf::from("/var/cache/u"));
        assert_eq!(dirs.socket("warm"), Ok(PathBuf::from("/run/user/1000/neodesk-warm.sock")));
    }

    #[test]
    fn atomic_writes_keep_the_mode_and_write_through_symlinks() {
        let scratch = tempfile::tempdir().unwrap();
        let real = scratch.path().join("dotfiles/kitty.conf");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let link = scratch.path().join("config/kitty.conf");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, "new").unwrap();
        assert!(link.is_symlink(), "the link stays");
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o640, "the file keeps its mode");
    }

    #[test]
    fn home_must_be_absolute() {
        assert_eq!(resolve_from(&env(&[("HOME", "u")])), Err(PathsError::HomeMissing));
        assert_eq!(resolve_from(&env(&[])), Err(PathsError::HomeMissing));
    }

    #[test]
    fn atomic_writes_create_the_folder_and_replace_the_file() {
        let scratch = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let path = scratch.path().join("a/b/file.toml");
        write_atomic(&path, "one").unwrap_or_else(|e| unreachable!("{e}"));
        write_atomic(&path, "two").unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(fs::read_to_string(&path).unwrap_or_default(), "two");
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap_or(scratch.path()))
            .map(|d| {
                d.filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().starts_with(".neodesk-")).count()
            })
            .into_iter()
            .collect();
        assert_eq!(leftovers, vec![0], "no temporary file is left behind");
    }

    #[test]
    fn ensure_standard_user_dirs_creates_all_folders_and_xdg_config_without_clobbering() {
        let scratch = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        ensure_standard_user_dirs(scratch.path());
        for dir in STANDARD_USER_DIRS {
            assert!(scratch.path().join(dir).is_dir(), "missing standard folder {dir}");
        }
        let cfg = scratch.path().join(".config/user-dirs.dirs");
        assert!(cfg.is_file());
        let text = fs::read_to_string(&cfg).unwrap_or_default();
        assert!(text.contains("XDG_VIDEOS_DIR=\"$HOME/Videos\""));
        assert!(text.contains("XDG_DOWNLOAD_DIR=\"$HOME/Downloads\""));

        // Existing custom user-dirs.dirs must never be overwritten.
        fs::write(&cfg, "XDG_DESKTOP_DIR=\"$HOME/Desk\"\n").unwrap_or_else(|e| unreachable!("{e}"));
        ensure_standard_user_dirs(scratch.path());
        assert_eq!(fs::read_to_string(&cfg).unwrap_or_default(), "XDG_DESKTOP_DIR=\"$HOME/Desk\"\n");

        // GTK 4 manual font rendering is seeded cleanly without clobbering existing settings (#159).
        let gtk4_ini = scratch.path().join(".config/gtk-4.0/settings.ini");
        assert!(fs::read_to_string(&gtk4_ini).unwrap_or_default().contains("gtk-font-rendering=manual"));
        fs::write(&gtk4_ini, "[Settings]\ngtk-font-name=Selawik 10\n").unwrap_or_else(|e| unreachable!("{e}"));
        ensure_gtk4_font_rendering_setting(&scratch.path().join(".config"));
        let migrated = fs::read_to_string(&gtk4_ini).unwrap_or_default();
        assert!(migrated.contains("gtk-font-rendering=manual"));
        assert!(migrated.contains("gtk-font-name=Selawik 10"));
        fs::write(&gtk4_ini, "[Settings]\ngtk-font-rendering=automatic\n").unwrap_or_else(|e| unreachable!("{e}"));
        ensure_gtk4_font_rendering_setting(&scratch.path().join(".config"));
        assert_eq!(fs::read_to_string(&gtk4_ini).unwrap_or_default(), "[Settings]\ngtk-font-rendering=automatic\n");
    }
}
