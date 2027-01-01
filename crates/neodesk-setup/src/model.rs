// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure configuration choices, wallpaper discovery, and atomic config writer for NeoDesk First-Run Setup.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_core::config::{self, Value as ConfigValue};
use neodesk_core::helper::{self, MANDATORY_SYSTEM_PACKAGES, StatusRunner};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model as theme_model;

const PACMAN: &str = "/usr/bin/pacman";

/// Completion marker written under `$XDG_STATE_HOME/neodesk/` once the user finishes first-run setup.
pub const MARKER_FILE: &str = "setup-complete";
const MAX_WALLPAPERS: usize = 24;
const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp"];

/// Idle lock timeout presets offered in the Security step (`0` = never auto-lock).
pub const LOCK_TIMEOUT_PRESETS: &[(u32, &str)] =
    &[(300, "5 minutes"), (600, "10 minutes"), (900, "15 minutes"), (1800, "30 minutes"), (0, "Never")];

/// Wizard selections gathered across all steps and committed on Finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupChoices {
    /// Built-in NeoDesk theme key (`"rose-gold"`, ...).
    pub theme: String,
    /// Animation mode (`"full"` or `"reduced"`).
    pub animations: String,
    /// Optional wallpaper path selected for desktop & lock screen.
    pub wallpaper: Option<PathBuf>,
    /// Use 24-hour clock format.
    pub clock_24h: bool,
    /// Enable Night Light after sunset.
    pub night_light: bool,
    /// Enable fingerprint / Touch ID on the lock screen.
    pub fingerprint: bool,
    /// Idle lock timeout in seconds (`0` = disabled).
    pub lock_timeout_s: u32,
}

impl Default for SetupChoices {
    fn default() -> Self {
        Self {
            theme: "slate".to_owned(),
            animations: "full".to_owned(),
            wallpaper: None,
            clock_24h: false,
            night_light: true,
            fingerprint: true,
            lock_timeout_s: 300,
        }
    }
}

/// Return the subset of [`MANDATORY_SYSTEM_PACKAGES`] for which `is_installed` reports `false`.
#[must_use]
pub fn missing_mandatory_components(is_installed: &dyn Fn(&str) -> bool) -> Vec<&'static str> {
    MANDATORY_SYSTEM_PACKAGES.iter().copied().filter(|pkg| !is_installed(pkg)).collect()
}

/// Inspect the host via read-only `pacman -Qq` and return any missing mandatory NeoDesk packages.
#[must_use]
pub fn missing_host_components() -> Vec<&'static str> {
    missing_mandatory_components(&|package| {
        Command::new(PACMAN)
            .args(["-Qq", "--", package])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Ask `neodesk-helper` (via a single Polkit prompt) to install all mandatory system components.
///
/// # Errors
/// Returns a user-facing error if Polkit authorization fails or `pacman` exits non-zero.
pub fn install_mandatory_components(run: StatusRunner<'_>) -> Result<(), String> {
    helper::ask(&["install-system-components"], "mandatory system components were not installed", run)
        .map_err(|err| err.0)
}

/// Persist the completion marker under `$XDG_STATE_HOME/neodesk/setup-complete` so First-Run Setup
/// never re-launches on subsequent logins (users can still re-open it anytime via `neodesk setup` or Settings).
///
/// # Errors
/// Returns an error if the state directory or marker file cannot be created.
pub fn mark_complete(dirs: &XdgDirs) -> Result<(), String> {
    let state_dir = dirs.state_dir();
    fs::create_dir_all(&state_dir).map_err(|err| format!("create state dir: {err}"))?;
    fs::write(state_dir.join(MARKER_FILE), "done\n").map_err(|err| format!("write setup marker: {err}"))?;
    Ok(())
}

/// Whether first-run setup has already completed for `dirs` (`$XDG_STATE_HOME/neodesk/setup-complete`).
///
/// Rely strictly on the explicit completion marker rather than the mere presence of `config.toml`,
/// because `neodesk-comp` and `neodesk-shell` ensure a default `config.toml` on first login before
/// `neodesk-setup --if-needed` starts.
#[must_use]
pub fn is_complete(dirs: &XdgDirs) -> bool {
    dirs.state_dir().join(MARKER_FILE).is_file()
}

/// Discover available wallpaper images in `~/Pictures/Wallpapers` and `/usr/share/backgrounds`.
#[must_use]
pub fn discover_wallpapers(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in [
        home.join("Pictures").join("Wallpapers"),
        PathBuf::from(neodesk_core::theme::SYSTEM_WALLPAPERS_DIR),
        PathBuf::from("/usr/share/backgrounds"),
    ] {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        let mut batch: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
            })
            .collect();
        batch.sort();
        for item in batch {
            if found.len() >= MAX_WALLPAPERS {
                return found;
            }
            found.push(item);
        }
    }
    found
}

/// Validate `choices` and persist NeoDesk's native TOML configuration files + completion marker.
///
/// # Errors
/// Returns an error if the chosen theme is unknown or a config file cannot be written.
pub fn apply_choices(dirs: &XdgDirs, choices: &SetupChoices) -> Result<(), String> {
    if theme_model::builtin(&choices.theme).is_err() {
        return Err(format!("unknown theme {:?}", choices.theme));
    }
    let config_file = dirs.config_file();
    let mut cfg = config::load(&config_file).unwrap_or_default();
    cfg = cfg
        .with_value("appearance", "theme", &ConfigValue::Str(choices.theme.clone()))
        .map_err(|err| format!("set theme: {err}"))?;
    cfg = cfg
        .with_value("appearance", "animations", &ConfigValue::Str(choices.animations.clone()))
        .map_err(|err| format!("set animations: {err}"))?;
    if let Some(ref wp) = choices.wallpaper {
        cfg = cfg
            .with_value("wallpaper", "mode", &ConfigValue::Str("image".to_owned()))
            .map_err(|err| format!("set wallpaper mode: {err}"))?;
        cfg = cfg
            .with_value("wallpaper", "image", &ConfigValue::Str(wp.to_string_lossy().into_owned()))
            .map_err(|err| format!("set wallpaper: {err}"))?;
    } else {
        cfg = cfg
            .with_value("wallpaper", "mode", &ConfigValue::Str("image".to_owned()))
            .map_err(|err| format!("set wallpaper mode: {err}"))?;
        cfg = cfg
            .with_value("wallpaper", "image", &ConfigValue::Str(String::new()))
            .map_err(|err| format!("clear wallpaper image: {err}"))?;
    }
    config::write(&cfg, &config_file).map_err(|err| format!("write config.toml: {err}"))?;

    let cfg_dir = dirs.config_home.join("neodesk");
    fs::create_dir_all(&cfg_dir).map_err(|err| format!("create config dir: {err}"))?;

    let lock_image = choices.wallpaper.as_ref().map_or_else(String::new, |p| p.to_string_lossy().into_owned());
    let lock_toml = format!("image = {}\nfingerprint = {}\n", toml_quote(&lock_image), choices.fingerprint);
    fs::write(cfg_dir.join("lock.toml"), lock_toml).map_err(|err| format!("write lock.toml: {err}"))?;

    let lock_minutes = i64::from(choices.lock_timeout_s) / 60;
    let screen_off_minutes = if lock_minutes == 0 { 0 } else { lock_minutes.saturating_add(2) };
    let idle_toml = format!(
        "lock_minutes = {lock_minutes}\nscreen_off_minutes = {screen_off_minutes}\nsleep_minutes = 0\nlock_on_suspend = {}\npower_button = \"power-menu\"\n",
        lock_minutes > 0
    );
    fs::write(cfg_dir.join("idle.toml"), idle_toml).map_err(|err| format!("write idle.toml: {err}"))?;

    let nl_toml = format!(
        "enabled = {}\nschedule = true\ntemperature = 3800\nstart = \"21:00\"\nend = \"07:00\"\n",
        choices.night_light
    );
    fs::write(cfg_dir.join("night-light.toml"), nl_toml).map_err(|err| format!("write night-light.toml: {err}"))?;

    mark_complete(dirs)?;
    Ok(())
}

fn toml_quote(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.to_path_buf(),
            config_home: root.join(".config"),
            cache_home: root.join(".cache"),
            state_home: root.join(".local/state"),
            data_home: root.join(".local/share"),
            runtime_dir: None,
        }
    }

    #[test]
    fn apply_choices_rejects_unknown_theme_without_writing_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(dir.path());
        let bad = SetupChoices { theme: "nonexistent-theme".to_owned(), ..SetupChoices::default() };
        let err = apply_choices(&dirs, &bad).expect_err("must reject unknown theme");
        assert!(err.contains("unknown theme"), "unexpected error: {err}");
        assert!(!is_complete(&dirs));
    }

    #[test]
    fn apply_choices_writes_all_native_configs_and_completion_marker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(dir.path());
        let choices = SetupChoices {
            theme: "rose-gold".to_owned(),
            animations: "reduced".to_owned(),
            wallpaper: Some(PathBuf::from("/tmp/wall.png")),
            clock_24h: true,
            night_light: true,
            fingerprint: true,
            lock_timeout_s: 600,
        };
        apply_choices(&dirs, &choices).expect("apply");
        assert!(is_complete(&dirs));
        let loaded = config::load(&dirs.config_file()).expect("load config");
        assert_eq!(loaded.appearance.theme, "rose-gold");
        assert_eq!(loaded.appearance.animations, "reduced");
        let lock_txt = fs::read_to_string(dirs.config_home.join("neodesk/lock.toml")).expect("lock");
        assert!(lock_txt.contains("fingerprint = true"));
        let idle_txt = fs::read_to_string(dirs.config_home.join("neodesk/idle.toml")).expect("idle");
        assert!(idle_txt.contains("lock_minutes = 10"));
        assert!(idle_txt.contains("screen_off_minutes = 12"));
    }

    #[test]
    fn missing_mandatory_components_detects_every_absent_package() {
        let missing = missing_mandatory_components(&|pkg| pkg != "wine" && pkg != "scx-scheds");
        assert_eq!(missing, vec!["wine", "scx-scheds"]);
        let none_missing = missing_mandatory_components(&|_| true);
        assert_eq!(none_missing, Vec::<&str>::new());
    }

    #[test]
    fn install_mandatory_components_invokes_helper_allow_list() {
        let recorded: std::cell::RefCell<Vec<String>> = std::cell::RefCell::default();
        let runner = |argv: &[String]| {
            recorded.borrow_mut().extend_from_slice(argv);
            Ok((0, String::new()))
        };
        install_mandatory_components(&runner).expect("helper install");
        assert_eq!(*recorded.borrow(), vec![helper::PKEXEC, helper::HELPER, "install-system-components"]);
    }

    #[test]
    fn default_config_alone_still_shows_first_run_until_marked_complete() {
        let dir = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(dir.path());
        assert!(!is_complete(&dirs), "fresh user without marker needs onboarding");

        // Compositor/shell auto-create config.toml on first login before neodesk-setup starts;
        // that must NOT suppress the First-Run Setup Wizard.
        fs::create_dir_all(dirs.config_file().parent().expect("parent")).expect("mkdir");
        fs::write(dirs.config_file(), "[appearance]\ntheme = \"rose-gold\"\n").expect("write cfg");
        assert!(!is_complete(&dirs), "auto-created config.toml alone must still launch first-run wizard");

        mark_complete(&dirs).expect("mark_complete");
        assert!(is_complete(&dirs), "explicit completion marker prevents relaunch");
    }
}
