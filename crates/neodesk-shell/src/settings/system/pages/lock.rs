// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Lock & login page: lock after idle, lock on sleep, fingerprints; login theme and images, lockout
//! (`neodesk.settings.pages.lock`).

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::config::{self, Value as ConfigValue};
use neodesk_core::pyrepr;
use neodesk_core::pyvalue;
use neodesk_core::theme::{apply, model};
use neodesk_pam::pin::{self, PinKind};

use super::power::{idle_choice, int, set_idle};
use crate::settings::context::Desktop;
use crate::settings::controls::build::{action, choice, info, rows, text, toggle};
use crate::settings::controls::{
    PageSpec, Res, Row, RowAction, Section, SettingError, always, get, options as fixed, set,
};
use crate::settings::personal::pages::wallpaper::{Wallpaper, lock_and_login};
use crate::settings::system::backends::fingerprint::{Prints, finger_name};
use crate::settings::system::backends::{conf_files, idle::Idle, int_text, is_digits};
use crate::settings::tools::{self, Helper};

/// The login screen follows the desktop theme.
pub const FOLLOW: &str = "follow";
/// Wrong passwords before the account is locked (0: never).
pub const ATTEMPTS: [i64; 4] = [0, 3, 5, 10];
/// How long a locked account stays locked (0: until an administrator unlocks it).
pub const LOCKOUT_SECONDS: [i64; 5] = [60, 300, 600, 1800, 0];
/// `pam_faillock`'s own defaults: (deny, `unlock_time`).
pub const FAILLOCK_DEFAULTS: (&str, &str) = ("3", "600");
const SECONDS_PER_MINUTE: i64 = 60;
/// The login theme's main file.
pub const QML: &str = "Main.qml";
/// SDDM's configuration, in reading order.
pub const SDDM_CONFIGS: [&str; 3] = ["/usr/lib/sddm/sddm.conf.d", "/etc/sddm.conf.d", "/etc/sddm.conf"];

#[allow(clippy::unwrap_used)] // a literal pattern, checked by the tests
static THEME_DIR_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[A-Za-z0-9._-]{1,64})$").unwrap());

/// System files the page reads (tests point them at a temporary tree).
#[derive(Debug, Clone)]
pub struct SystemFiles {
    /// `pam_faillock`'s configuration.
    pub faillock_conf: PathBuf,
    /// The installed login themes.
    pub sddm_themes: PathBuf,
    /// SDDM's configuration (which theme is active, legacy fallback).
    pub sddm_configs: Vec<PathBuf>,
    /// Native `neodesk-greeter` configuration (`/etc/neodesk/greeter.toml`).
    pub greeter_conf: PathBuf,
    /// System directory holding per-user login/lock PIN metadata (`*.meta`).
    pub pins_dir: PathBuf,
}

impl Default for SystemFiles {
    fn default() -> Self {
        Self {
            faillock_conf: PathBuf::from("/etc/security/faillock.conf"),
            sddm_themes: PathBuf::from("/usr/share/sddm/themes"),
            sddm_configs: SDDM_CONFIGS.iter().map(PathBuf::from).collect(),
            greeter_conf: PathBuf::from("/etc/neodesk/greeter.toml"),
            pins_dir: PathBuf::from(pin::SYSTEM_PINS_DIR),
        }
    }
}

/// Themes the login screen (the theme is applied in the background: the administrator prompt waits).
pub type ApplyLogin = Rc<dyn Fn(model::Theme)>;

/// Where the page's settings live.
pub struct Sources {
    /// The desktop.
    pub desktop: Rc<Desktop>,
    /// hypridle's settings (shared with the Power page).
    pub idle: Rc<Idle>,
    /// The fingerprint reader.
    pub prints: Rc<dyn Prints>,
    /// Supplies the lock and login image controls.
    pub wallpaper: Rc<Wallpaper>,
    /// Themes the login screen.
    pub apply_login: ApplyLogin,
    /// The helper (the lockout).
    pub helper: Helper,
    /// System files.
    pub files: SystemFiles,
}

/// (failed attempts before lockout, lockout seconds) from faillock.conf, as the page shows them.
#[must_use]
pub fn faillock_values(conf: &Path) -> (String, String) {
    let (mut deny, mut unlock) = (FAILLOCK_DEFAULTS.0.to_owned(), FAILLOCK_DEFAULTS.1.to_owned());
    let text = std::fs::read_to_string(conf).unwrap_or_default();
    for line in pyrepr::splitlines(&text) {
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = pyrepr::strip(value);
        if pyrepr::lstrip(line).starts_with('#') || !is_digits(value) {
            continue;
        }
        match pyrepr::strip(key) {
            "deny" => deny = int_text(value),
            "unlock_time" => unlock = int_text(value),
            _ => {}
        }
    }
    (deny, unlock)
}

/// The folder of the SDDM theme named by `[Theme] Current=` (later files win, as in SDDM).
///
/// # Errors
/// No valid theme is named, it has no Main.qml, or a configuration file cannot be read.
pub fn active_sddm_theme(themes: &Path, configs: &[PathBuf]) -> Res<PathBuf> {
    let mut files = Vec::new();
    for entry in configs {
        if entry.is_dir() {
            files.extend(conf_files(entry));
        } else if entry.is_file() {
            files.push(entry.clone());
        }
    }
    let mut current: Option<String> = None;
    for path in files {
        let text = std::fs::read_to_string(&path).map_err(|err| SettingError(err.to_string()))?;
        let mut section: Option<String> = None;
        for raw in pyrepr::splitlines(&text) {
            let line = pyrepr::strip(raw);
            if line.starts_with('[') && line.ends_with(']') {
                let inside = line.get(1..line.len() - 1).unwrap_or_default(); // "[" alone: Python's line[1:-1] is ""
                section = Some(pyrepr::strip(inside).to_owned());
            } else if section.as_deref() == Some("Theme")
                && let Some((key, value)) = line.split_once('=')
                && pyrepr::strip(key) == "Current"
            {
                current = Some(pyrepr::strip(value).to_owned());
            }
        }
    }
    let Some(current) = current.clone().filter(|c| THEME_DIR_NAME.is_match(c).unwrap_or(false)) else {
        let found = current.as_deref().map_or_else(|| "None".to_owned(), pyrepr::string);
        return Err(SettingError(format!("no valid [Theme] Current= in the SDDM configuration (found {found})")));
    };
    let folder = themes.join(&current);
    if !folder.join(QML).is_file() {
        return Err(SettingError(format!("SDDM theme {} has no {QML}", pyrepr::string(&current))));
    }
    Ok(folder)
}

/// Whether `/etc/neodesk/greeter.toml` shows the user list (`Some(!hide_users)`), or `None` if absent.
#[must_use]
pub fn greeter_shows_user_list(greeter_conf: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(greeter_conf).ok()?;
    for raw in pyrepr::splitlines(&text) {
        let line = pyrepr::strip(raw);
        if line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && pyrepr::strip(key) == "hide_users"
        {
            match pyrepr::strip(value) {
                "true" => return Some(false),
                "false" => return Some(true),
                _ => {}
            }
        }
    }
    Some(true)
}

/// Whether the active login theme shows a list of users (its QML draws one from SDDM's user model).
#[must_use]
pub fn has_user_list(themes: &Path, configs: &[PathBuf]) -> bool {
    active_sddm_theme(themes, configs)
        .ok()
        .and_then(|folder| std::fs::read_to_string(folder.join(QML)).ok())
        .is_some_and(|main| main.contains("model: userModel"))
}

/// How long a locked account stays locked.
#[must_use]
pub fn lockout_label(seconds: i64) -> String {
    if seconds == 0 {
        return "Until an administrator unlocks it".to_owned();
    }
    let minutes = seconds.div_euclid(SECONDS_PER_MINUTE);
    format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
}

/// How many wrong passwords lock the account.
#[must_use]
pub fn attempts_label(count: i64) -> String {
    if count == 0 { "Never".to_owned() } else { format!("{count} wrong passwords") }
}

/// Theme only the login screen, off Settings' thread (the administrator prompt waits for the user); problems are
/// shown on the open page.
#[must_use]
pub fn apply_login_in_background(desktop: &Rc<Desktop>) -> ApplyLogin {
    let (dirs, out) = (desktop.dirs.clone(), desktop.outbox());
    Rc::new(move |theme: model::Theme| {
        let (dirs, out, reporting) = (dirs.clone(), out.clone(), out.clone());
        let started = std::thread::Builder::new().name("neodesk-login-theme".to_owned()).spawn(move || {
            let work = || -> Result<Vec<String>, String> {
                let state = apply::load_state(&dirs).map_err(|err| err.to_string())?;
                let mut ctx = apply::Context::new(dirs.clone(), state);
                let settings = config::load(&dirs.config_file()).map_err(|err| err.to_string())?;
                let previous = model::builtin(&settings.appearance.theme).map_err(|err| err.to_string())?;
                let report = apply::apply_theme(&theme, &["sddm".to_owned()], &mut ctx, &previous)
                    .map_err(|err| err.to_string())?;
                if Path::new(apply::HELPER).is_file() {
                    let output = std::process::Command::new(apply::PKEXEC)
                        .args([apply::HELPER, "greeter-theme", &theme.key])
                        .stdin(std::process::Stdio::null())
                        .output();
                    match output {
                        Ok(out) if out.status.success() => {}
                        Ok(out) => {
                            let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                            let msg = if detail.is_empty() {
                                format!("login screen theme helper exited with {}", out.status)
                            } else {
                                format!("login screen theme could not be applied: {detail}")
                            };
                            let mut failed: Vec<String> = report.failed.into_iter().map(|(_, p)| p).collect();
                            failed.push(msg);
                            return Ok(failed);
                        }
                        Err(err) => {
                            let mut failed: Vec<String> = report.failed.into_iter().map(|(_, p)| p).collect();
                            failed.push(format!("login screen theme helper could not start: {err}"));
                            return Ok(failed);
                        }
                    }
                }
                Ok(report.failed.into_iter().map(|(_, problem)| problem).collect())
            };
            // The Python reference let a failure before theming through to its thread, which printed it.
            for problem in work().unwrap_or_else(|err| vec![err]) {
                reporting.notify(&problem);
            }
        });
        if let Err(err) = started {
            out.notify(&err.to_string());
        }
    })
}

fn current_username() -> Option<String> {
    if let Ok(Some(user)) = nix::unistd::User::from_uid(nix::unistd::Uid::current()) {
        return Some(user.name);
    }
    std::env::var("USER").ok().filter(|s| !s.is_empty())
}

/// The page's settings and their backends.
pub struct LockPage {
    s: Sources,
    enrolling: Rc<Cell<bool>>,
    selected_pin_kind: Cell<PinKind>,
}

impl LockPage {
    /// Bind the page.
    #[must_use]
    pub fn new(sources: Sources) -> Rc<Self> {
        let initial_kind = current_username()
            .and_then(|u| pin::read_pin_meta(&sources.files.pins_dir, &u))
            .map_or(PinKind::Pin4, |m| m.kind);
        Rc::new(Self { s: sources, enrolling: Rc::new(Cell::new(false)), selected_pin_kind: Cell::new(initial_kind) })
    }

    /// Human-readable status of the current user's login & lock PIN.
    #[must_use]
    pub fn pin_status(&self) -> String {
        let Some(user) = current_username() else {
            return "Unavailable".to_owned();
        };
        pin::read_pin_meta(&self.s.files.pins_dir, &user)
            .map_or_else(|| "Off".to_owned(), |meta| format!("Enabled ({})", meta.kind.label()))
    }

    /// Selected PIN format key (`pin4`, `pin6`, `alphanumeric`).
    #[must_use]
    pub fn pin_kind(&self) -> String {
        self.selected_pin_kind.get().as_str().to_owned()
    }

    /// Choose the PIN format validated when setting a new PIN.
    ///
    /// # Errors
    /// Unknown PIN format key.
    pub fn set_pin_kind(&self, raw: &str) -> Res<()> {
        let kind = PinKind::parse(raw).ok_or_else(|| SettingError(format!("unknown PIN format {raw:?}")))?;
        self.selected_pin_kind.set(kind);
        Ok(())
    }

    /// Validate and persist a new login & lock PIN for the current user via `neodesk-helper` (over stdin, never argv).
    ///
    /// # Errors
    /// The PIN fails format validation, username is invalid, or the helper refused.
    pub fn set_pin(&self, candidate: &str) -> Res<()> {
        let kind = self.selected_pin_kind.get();
        let trimmed = candidate.trim_end_matches(['\r', '\n']);
        pin::validate_pin(kind, trimmed).map_err(SettingError)?;
        let user = current_username()
            .filter(|u| pin::is_valid_username(u))
            .ok_or_else(|| SettingError::new("could not determine current UNIX username"))?;
        let payload = format!("{trimmed}\n");
        neodesk_core::helper::ask_with_stdin(
            &["pin-set", &user, kind.as_str()],
            payload.as_bytes(),
            "the login PIN was not saved",
        )
        .map_err(|err| SettingError(err.0))?;
        self.s.desktop.changed();
        Ok(())
    }

    /// Remove the current user's login & lock PIN via `neodesk-helper`.
    ///
    /// # Errors
    /// Username is invalid or the helper refused.
    pub fn clear_pin(&self) -> Res<Option<String>> {
        let user = current_username()
            .filter(|u| pin::is_valid_username(u))
            .ok_or_else(|| SettingError::new("could not determine current UNIX username"))?;
        tools::ask_helper(&self.s.helper, &["pin-clear", &user], "the login PIN was not removed")?;
        self.s.desktop.changed();
        Ok(Some("Login & lock PIN removed".to_owned()))
    }

    /// Whether a fingerprint is being saved.
    #[must_use]
    pub fn enrolling(&self) -> bool {
        self.enrolling.get()
    }

    /// Saved fingers with Remove.
    #[must_use]
    pub fn finger_rows(&self) -> Vec<Row> {
        self.s
            .prints
            .enrolled()
            .into_iter()
            .map(|finger| {
                let (prints, removed) = (Rc::clone(&self.s.prints), finger.clone());
                Row::new(
                    &finger_name(&finger),
                    "",
                    vec![RowAction::new("Remove", move || prints.remove(&removed)).destructive()],
                    "auth-fingerprint-symbolic",
                )
            })
            .collect()
    }

    /// Save another finger (or stop); progress and the result arrive as page messages.
    ///
    /// # Errors
    /// Every finger is saved, or the reader refused.
    pub fn enroll(&self) -> Res<String> {
        if self.enrolling.get() {
            self.s.prints.cancel_enroll();
            self.enrolling.set(false);
            return Ok("Stopped adding a fingerprint".to_owned());
        }
        let finger = self.s.prints.next_finger()?;
        let (desktop, enrolling) = (Rc::clone(&self.s.desktop), Rc::clone(&self.enrolling));
        let done = Rc::new(move |saved: bool, message: &str| {
            enrolling.set(false);
            desktop.notify(message);
            if saved {
                desktop.changed();
            }
        });
        let desktop = Rc::clone(&self.s.desktop);
        self.s.prints.enroll(&finger, Rc::new(move |message: &str| desktop.notify(message)), done)?;
        self.enrolling.set(true);
        Ok(format!("Touch the sensor with your {}", finger_name(&finger).to_lowercase()))
    }

    /// FOLLOW, or the theme the login screen keeps when the desktop theme changes.
    ///
    /// # Errors
    /// The config or NeoDesk's theme records cannot be read.
    pub fn login_theme(&self) -> Res<String> {
        if self.s.desktop.load()?.appearance.themed_surfaces.iter().any(|s| s == "sddm") {
            return Ok(FOLLOW.to_owned());
        }
        let state = apply::load_state(&self.s.desktop.dirs).map_err(|err| SettingError(err.to_string()))?;
        let current = state.get("sddm").and_then(|record| record.get("current")).filter(|v| pyvalue::truthy(v));
        Ok(current.map_or_else(|| FOLLOW.to_owned(), pyvalue::to_str))
    }

    /// Follow the desktop theme, or keep one theme at login.
    ///
    /// # Errors
    /// Not a theme, or the config cannot be saved.
    pub fn set_login_theme(&self, key: &str) -> Res<()> {
        let appearance = self.s.desktop.load()?.appearance;
        let mut surfaces: Vec<String> = appearance.themed_surfaces.iter().filter(|n| *n != "sddm").cloned().collect();
        if key == FOLLOW {
            surfaces.push("sddm".to_owned());
        }
        let theme = model::builtin(if key == FOLLOW { &appearance.theme } else { key })
            .map_err(|err| SettingError(err.to_string()))?;
        self.s.desktop.set_config("appearance", "themed_surfaces", &ConfigValue::List(surfaces))?;
        (self.s.apply_login)(theme);
        Ok(())
    }

    /// (wrong passwords before lockout, seconds locked).
    #[must_use]
    pub fn lockout(&self) -> (String, String) {
        faillock_values(&self.s.files.faillock_conf)
    }

    /// Failed-password lockout (asks for the administrator password).
    ///
    /// # Errors
    /// The helper refused.
    pub fn set_lockout(&self, deny: Option<i64>, unlock: Option<i64>) -> Res<()> {
        let (current_deny, current_unlock) = self.lockout();
        let deny = deny.map_or(current_deny, |d| d.to_string());
        let unlock = unlock.map_or(current_unlock, |u| u.to_string());
        tools::ask_helper(&self.s.helper, &["faillock", &deny, &unlock], "the lockout was not changed")
    }

    /// Whether the login screen lists users (reads `/etc/neodesk/greeter.toml` first, falling back to SDDM).
    #[must_use]
    pub fn user_list(&self) -> String {
        let shown = greeter_shows_user_list(&self.s.files.greeter_conf)
            .unwrap_or_else(|| has_user_list(&self.s.files.sddm_themes, &self.s.files.sddm_configs));
        if shown {
            "Shown by this login theme".to_owned()
        } else {
            "This login theme asks for a name instead of listing users".to_owned()
        }
    }

    /// Basic settings (hardware-adaptive `H238`: hides Fingerprints when no biometric reader is present).
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (reading, writing) = (Rc::clone(&self.s.idle), Rc::clone(&self.s.idle));
        let (pin_stat, pin_k_get, pin_k_set, pin_set, pin_clear) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let mut sections = vec![
            Section::new(
                "Locking",
                vec![
                    idle_choice(
                        "Lock the screen after",
                        &self.s.idle,
                        |s| s.lock_minutes,
                        |s, m| s.lock_minutes = m,
                        "",
                    ),
                    toggle(
                        "Lock when going to sleep",
                        get(move || Ok(reading.read()?.lock_on_suspend)),
                        set(move |on: bool| set_idle(&writing, |s| s.lock_on_suspend = on)),
                        "",
                    ),
                ],
            ),
            Section::new(
                "Login & lock PIN",
                vec![
                    info("PIN status", always(move || pin_stat.pin_status())),
                    choice(
                        "PIN format",
                        always(|| {
                            fixed(&[
                                ("pin4", "4-digit PIN"),
                                ("pin6", "6-digit PIN"),
                                ("alphanumeric", "Alphanumeric (with letters)"),
                            ])
                        }),
                        always(move || pin_k_get.pin_kind()),
                        set(move |kind: String| pin_k_set.set_pin_kind(&kind)),
                        "4- and 6-digit PINs submit automatically; alphanumeric PINs accept letters, numbers and symbols",
                    ),
                    text(
                        "Set or change PIN",
                        always(String::new),
                        set(move |value: String| pin_set.set_pin(&value)),
                        "Enter new PIN",
                        "Stored as a salted PBKDF2-HMAC-SHA256 hash; asks for the administrator password",
                    ),
                    action(
                        "Remove PIN",
                        get(move || pin_clear.clear_pin()),
                        "Asks for the administrator password",
                        true,
                    ),
                ],
            ),
        ];
        if self.s.prints.has_reader() {
            let (listing, enrolling) = (Rc::clone(self), Rc::clone(self));
            sections.push(Section::new(
                "Fingerprints",
                vec![
                    rows("Saved fingerprints", always(move || listing.finger_rows()), "No fingerprints saved", ""),
                    action(
                        "Add a fingerprint",
                        get(move || enrolling.enroll().map(Some)),
                        "Press again to stop",
                        false,
                    ),
                ],
            ));
        }
        sections
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let p = |page: &Rc<Self>| Rc::clone(page);
        let (s1, s2, s3, s4, s5, s6, s7) = (p(self), p(self), p(self), p(self), p(self), p(self), p(self));
        vec![
            Section::new(
                "Login screen",
                vec![
                    choice(
                        "Login screen theme",
                        get(|| {
                            let mut options = fixed(&[(FOLLOW, "Same as the desktop")]);
                            let themes = model::all_builtin().map_err(|err| SettingError(err.to_string()))?;
                            options.extend(themes.into_iter().map(|t| (t.key, t.name)));
                            Ok(options)
                        }),
                        get(move || s1.login_theme()),
                        set(move |key: String| s2.set_login_theme(&key)),
                        "Changing it asks for the administrator password",
                    ),
                    info("User list", always(move || s3.user_list())),
                ],
            ),
            lock_and_login(&self.s.wallpaper),
            Section::new(
                "Wrong passwords",
                vec![
                    choice(
                        "Lock the account after",
                        always(|| ATTEMPTS.iter().map(|n| (n.to_string(), attempts_label(*n))).collect()),
                        always(move || s4.lockout().0),
                        set(move |value: String| s5.set_lockout(Some(int(&value)?), None)),
                        "Asks for the administrator password",
                    ),
                    choice(
                        "Locked for",
                        always(|| LOCKOUT_SECONDS.iter().map(|s| (s.to_string(), lockout_label(*s))).collect()),
                        always(move || s6.lockout().1),
                        set(move |value: String| s7.set_lockout(None, Some(int(&value)?))),
                        "",
                    ),
                ],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "lock",
            "Lock & login",
            "system-lock-screen-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::settings::structure;
    use crate::settings::system::backends::idle::IdleSettings;
    use crate::settings::system::backends::test_support::{
        self as support, FakeFingerprints, Found, desktop, notes, write,
    };

    struct Setup {
        page: Rc<LockPage>,
        prints: Rc<FakeFingerprints>,
        applied: Rc<RefCell<Vec<String>>>,
        asked: Rc<RefCell<Vec<Vec<String>>>>,
        root: tempfile::TempDir,
    }

    fn setup(desktop: &Rc<Desktop>, configs: &str) -> Setup {
        let root = tempfile::tempdir().unwrap();
        let themes = root.path().join("themes");
        write(&themes.join("listing").join(QML), "ListView { model: userModel }");
        write(&themes.join("plain").join(QML), "TextField { }");
        let sddm = root.path().join("sddm.conf");
        write(&sddm, configs);
        let prints = Rc::new(FakeFingerprints::default());
        let applied = Rc::new(RefCell::new(Vec::new()));
        let applying = Rc::clone(&applied);
        let (helper, asked) = support::helper();
        let page = LockPage::new(Sources {
            desktop: Rc::clone(desktop),
            idle: Rc::new(Idle::new(root.path())),
            prints: Rc::clone(&prints) as Rc<dyn Prints>,
            wallpaper: Wallpaper::new(desktop, Rc::clone(&helper)),
            apply_login: Rc::new(move |theme: model::Theme| applying.borrow_mut().push(theme.key)),
            helper,
            files: SystemFiles {
                faillock_conf: root.path().join("faillock.conf"),
                sddm_themes: themes,
                sddm_configs: vec![sddm],
                greeter_conf: root.path().join("greeter.toml"),
                pins_dir: root.path().join("pins"),
            },
        });
        Setup { page, prints, applied, asked, root }
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _received, _home) = desktop();
        let found = setup(&desktop, "");
        assert_eq!(structure::render(&found.page.spec()), structure::golden("lock"));
    }

    #[test]
    fn locking_and_fingerprints() {
        let (desktop, mut received, _home) = desktop();
        let s = setup(&desktop, "");
        let found = Found::of([s.page.basic(), s.page.advanced()].concat());
        (found.choice("Lock the screen after").set)("15".to_owned()).unwrap();
        (found.toggle("Lock when going to sleep").set)(false).unwrap();
        let idle = Idle::new(s.root.path());
        let expected =
            IdleSettings { lock_minutes: 15, screen_off_minutes: 0, sleep_minutes: 0, lock_on_suspend: false };
        assert_eq!(idle.read().unwrap(), expected);
        let rows = (found.rows("Saved fingerprints").rows)().unwrap();
        let shown: Vec<(String, Vec<String>)> =
            rows.iter().map(|r| (r.title.clone(), r.actions.iter().map(|a| a.label.clone()).collect())).collect();
        assert_eq!(shown, [("Right index finger".to_owned(), vec!["Remove".to_owned()])]);
        assert!(rows[0].actions[0].destructive);
        (rows[0].actions[0].run)(String::new()).unwrap();
        let added = (found.action("Add a fingerprint").run)().unwrap();
        assert_eq!(added.as_deref(), Some("Touch the sensor with your left index finger"));
        assert_eq!(notes(&mut received), ["Touch the sensor again", "Fingerprint saved", "(changed)"]);
        assert_eq!(*s.prints.saved.borrow(), ["left-index-finger"]);
        assert!(s.page.enrolling(), "the fake finishes before the page marks it started, as the reference");
        let stopped = (found.action("Add a fingerprint").run)().unwrap();
        assert_eq!(stopped.as_deref(), Some("Stopped adding a fingerprint"));
        assert_eq!(s.prints.cancelled.get(), 1);
    }

    #[test]
    fn the_login_theme_follows_or_stays() {
        let (desktop, _received, _home) = desktop();
        let s = setup(&desktop, "");
        let found = Found::of(s.page.advanced());
        let theme = found.choice("Login screen theme");
        assert_eq!((theme.get)().unwrap(), FOLLOW, "sddm is themed with the desktop by default");
        (theme.set)("rose-gold".to_owned()).unwrap();
        assert!(!desktop.load().unwrap().appearance.themed_surfaces.contains(&"sddm".to_owned()));
        (theme.set)(FOLLOW.to_owned()).unwrap();
        let surfaces = desktop.load().unwrap().appearance.themed_surfaces;
        assert_eq!(surfaces.iter().filter(|s| *s == "sddm").count(), 1);
        assert_eq!(*s.applied.borrow(), ["rose-gold", "slate"]);
        assert_eq!(
            (theme.set)("neon".to_owned()),
            Err(SettingError::new("unknown theme 'neon' (known: rose-gold, slate, powder-blue, forest-green, sand)"))
        );
    }

    #[test]
    fn lockout_and_user_list() {
        let (desktop, _received, _home) = desktop();
        let s = setup(&desktop, "[Theme]\nCurrent=listing\n");
        let found = Found::of(s.page.advanced());
        let (after, locked) = (found.choice("Lock the account after"), found.choice("Locked for"));
        assert_eq!(((after.get)().unwrap(), (locked.get)().unwrap()), ("3".to_owned(), "600".to_owned()));
        write(&s.root.path().join("faillock.conf"), "deny = 5\n# unlock_time = 1\nunlock_time = 300\n");
        assert_eq!(((after.get)().unwrap(), (locked.get)().unwrap()), ("5".to_owned(), "300".to_owned()));
        (after.set)("10".to_owned()).unwrap();
        (locked.set)("0".to_owned()).unwrap();
        let expected: Vec<Vec<String>> =
            [["faillock", "10", "300"], ["faillock", "5", "0"]].iter().map(|a| a.map(str::to_owned).to_vec()).collect();
        assert_eq!(*s.asked.borrow(), expected);
        assert_eq!(lockout_label(60), "1 minute");
        assert_eq!((found.info("User list").get)().unwrap(), "Shown by this login theme");
        let plain = setup(&desktop, "[Theme]\nCurrent=plain\n");
        let user_list = Found::of(plain.page.advanced());
        assert_eq!(
            (user_list.info("User list").get)().unwrap(),
            "This login theme asks for a name instead of listing users"
        );
        assert!(!has_user_list(&s.root.path().join("missing"), &[]));
    }

    #[test]
    fn the_active_login_theme_is_read_as_sddm_reads_it() {
        let root = tempfile::tempdir().unwrap();
        let themes = root.path().join("themes");
        write(&themes.join("one").join(QML), "");
        write(&themes.join("two").join(QML), "");
        let dropins = root.path().join("sddm.conf.d");
        write(&dropins.join("10-a.conf"), "[Theme]\nCurrent=one\n[General]\nCurrent=two\n");
        write(&dropins.join("20-b.conf"), "[Theme]\n Current = two \n");
        write(&dropins.join(".hidden.conf"), "[Theme]\nCurrent=hidden\n");
        let main = root.path().join("sddm.conf");
        write(&main, "[\nCurrent=one\n");
        assert_eq!(active_sddm_theme(&themes, &[dropins.clone(), main.clone()]).unwrap(), themes.join("two"));
        write(&main, "[Theme]\nCurrent=../etc\n");
        let refused = active_sddm_theme(&themes, &[dropins, main]).unwrap_err();
        assert_eq!(refused.0, "no valid [Theme] Current= in the SDDM configuration (found '../etc')");
    }

    #[test]
    fn login_pin_reads_status_validates_formats_and_clears_via_helper() {
        let (desktop, _received, _home) = desktop();
        let s = setup(&desktop, "");
        let found = Found::of(s.page.basic());
        assert_eq!((found.info("PIN status").get)().unwrap(), "Off");
        assert_eq!((found.choice("PIN format").get)().unwrap(), "pin4");

        // Reject invalid PINs before ever invoking the privileged helper.
        assert!((found.text("Set or change PIN").set)("12ab".to_owned()).is_err());
        (found.choice("PIN format").set)("alphanumeric".to_owned()).unwrap();
        assert!((found.text("Set or change PIN").set)("123456".to_owned()).is_err());

        // Public metadata file updates PIN status cleanly.
        if let Some(user) = current_username() {
            let meta_path = s.root.path().join("pins").join(format!("{user}.meta"));
            write(&meta_path, &pin::render_meta(pin::PinMeta { enabled: true, kind: PinKind::Pin6 }));
            assert_eq!((found.info("PIN status").get)().unwrap(), "Enabled (6-digit PIN)");

            let msg = (found.action("Remove PIN").run)().unwrap();
            assert_eq!(msg.as_deref(), Some("Login & lock PIN removed"));
            assert_eq!(*s.asked.borrow(), vec![vec!["pin-clear".to_owned(), user]]);
        }
    }

    #[test]
    fn no_fingerprint_reader_hides_fingerprints_section() {
        let (desktop, _received, _home) = desktop();
        let s = setup(&desktop, "");
        s.prints.present.set(false);
        let found = Found::of(s.page.basic());
        assert!(!found.has("Saved fingerprints"), "machine without fingerprint reader hides Fingerprints");
        assert!(!found.has("Add a fingerprint"));
        assert!(found.has("PIN status"));
    }

    #[test]
    fn user_list_reads_native_greeter_toml_hide_users() {
        let (desktop, _received, _home) = desktop();
        let s = setup(&desktop, "");
        let conf = s.root.path().join("greeter.toml");
        write(&conf, "theme = \"rose-gold\"\nhide_users = false\n");
        assert_eq!(s.page.user_list(), "Shown by this login theme");
        write(&conf, "theme = \"rose-gold\"\nhide_users = true\n");
        assert_eq!(s.page.user_list(), "This login theme asks for a name instead of listing users");
    }
}
