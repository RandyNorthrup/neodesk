// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Security & privacy page: host firewall, encrypted DNS-over-TLS, LUKS & Secure Boot posture,
//! Flatpak app sandbox permissions, launcher privacy, file index, and browser history (`neodesk.settings.pages.privacy`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use neodesk_core::config::{self, BROWSERS, SearchConfig, Value as ConfigValue};
use neodesk_core::helper;
use neodesk_core::ipc::{self, IpcError, Request};
use neodesk_core::process::python_os_error;
use neodesk_core::pyrepr::strip;
use neodesk_services::security::{
    self, FirewallState, FlatpakAppPerm, LockdownMode, PrivateDnsMode, SecureBootState, SecurityPosture,
};

use crate::launcher::web;
use crate::settings::context::Desktop;
use crate::settings::controls::build::{action, choice, info, items, rows, text, toggle};
use crate::settings::controls::{
    Options, PageSpec, Res, Row, RowAction, Section, SettingError, always, get, options, set,
};
use crate::settings::personal::pages::appearance::NOTHING;
use crate::state::USAGE_FILE;

/// The file index's socket name.
pub const INDEXER: &str = "indexer";

/// System security backend for `Settings → Security & privacy`.
pub trait SecurityBackend {
    /// Current host security posture (firewall, Secure Boot, kernel lockdown, LUKS, SSH).
    fn posture(&self) -> SecurityPosture;
    /// Active default `firewalld` zone (`"public"` or `"home"`).
    fn default_firewall_zone(&self) -> String;
    /// Active system-wide encrypted DNS-over-TLS provider.
    fn dns_mode(&self) -> PrivateDnsMode;
    /// Enable or disable `firewalld.service`.
    ///
    /// # Errors
    /// Polkit approval cancelled or helper failed.
    fn set_firewall_enabled(&self, enabled: bool) -> Res<()>;
    /// Change default `firewalld` zone (`"public"` or `"home"`).
    ///
    /// # Errors
    /// Invalid zone or helper failed.
    fn set_firewall_zone(&self, zone: &str) -> Res<()>;
    /// Switch system-wide encrypted Private DNS mode.
    ///
    /// # Errors
    /// Invalid mode or helper failed.
    fn set_dns_mode(&self, mode: PrivateDnsMode) -> Res<()>;
    /// Enable or disable `sshd.service`.
    ///
    /// # Errors
    /// Polkit approval cancelled or helper failed.
    fn set_sshd_enabled(&self, enabled: bool) -> Res<()>;
    /// Installed Flatpak apps and their sandbox permission state.
    fn flatpak_apps(&self) -> Vec<FlatpakAppPerm>;
    /// Toggle a per-user Flatpak sandbox permission (`"home"`, `"network"`, `"devices"`).
    ///
    /// # Errors
    /// `flatpak override` failed.
    fn toggle_flatpak_perm(&self, app_id: &str, perm: &str, enable: bool) -> Res<String>;
    /// Reset all per-user Flatpak overrides for `app_id`.
    ///
    /// # Errors
    /// `flatpak override --reset` failed.
    fn reset_flatpak_app(&self, app_id: &str) -> Res<String>;
}

const POSTURE_CACHE_TTL: Duration = Duration::from_secs(5);

/// Live OS security backend backed by `neodesk_services::security` and `neodesk-helper`.
#[derive(Default)]
pub struct RealSecurityBackend {
    posture_cache: RefCell<Option<(Instant, SecurityPosture)>>,
}

impl RealSecurityBackend {
    fn invalidate(&self) {
        self.posture_cache.borrow_mut().take();
    }
}

fn run_helper_ok(argv: &[&str], fallback_msg: &str) -> Res<String> {
    let owned: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
    match helper::run_status(&owned) {
        Ok((0, out)) => {
            let trimmed = out.trim();
            Ok(if trimmed.is_empty() { fallback_msg.to_owned() } else { trimmed.to_owned() })
        }
        Ok((code, detail)) => Err(SettingError(if detail.trim().is_empty() {
            format!("Security change failed (exit {code})")
        } else {
            detail.trim().to_owned()
        })),
        Err(err) => Err(SettingError(err)),
    }
}

impl SecurityBackend for RealSecurityBackend {
    fn posture(&self) -> SecurityPosture {
        if let Some((at, cached)) = self.posture_cache.borrow().as_ref()
            && at.elapsed() < POSTURE_CACHE_TTL
        {
            return cached.clone();
        }
        let fresh = security::audit_posture();
        *self.posture_cache.borrow_mut() = Some((Instant::now(), fresh.clone()));
        fresh
    }

    fn default_firewall_zone(&self) -> String {
        security::current_firewall_default_zone()
    }

    fn dns_mode(&self) -> PrivateDnsMode {
        security::current_dns_mode()
    }

    fn set_firewall_enabled(&self, enabled: bool) -> Res<()> {
        self.invalidate();
        let mode = if enabled { "on" } else { "off" };
        run_helper_ok(&["firewall-toggle", mode], "Host firewall updated")?;
        Ok(())
    }

    fn set_firewall_zone(&self, zone: &str) -> Res<()> {
        self.invalidate();
        run_helper_ok(&["firewall-default-zone", zone], "Default firewall zone updated")?;
        Ok(())
    }

    fn set_dns_mode(&self, mode: PrivateDnsMode) -> Res<()> {
        self.invalidate();
        run_helper_ok(&["dns-mode", mode.as_str()], "Encrypted DNS updated")?;
        Ok(())
    }

    fn set_sshd_enabled(&self, enabled: bool) -> Res<()> {
        self.invalidate();
        run_helper_ok(&["sshd-toggle", if enabled { "on" } else { "off" }], "SSH server updated")?;
        Ok(())
    }

    fn flatpak_apps(&self) -> Vec<FlatpakAppPerm> {
        security::list_flatpak_app_permissions()
    }

    fn toggle_flatpak_perm(&self, app_id: &str, perm: &str, enable: bool) -> Res<String> {
        security::toggle_flatpak_permission(app_id, perm, enable).map_err(SettingError)
    }

    fn reset_flatpak_app(&self, app_id: &str) -> Res<String> {
        security::reset_flatpak_overrides(app_id).map_err(SettingError)
    }
}

/// A browser's name as people know it.
#[must_use]
pub fn browser_name(key: &str) -> String {
    web::BROWSERS.iter().find(|(k, _, _)| *k == key).map_or(key, |(_, name, _)| name).to_owned()
}

/// The page's settings and their backends.
pub struct Privacy {
    desktop: Rc<Desktop>,
    security: Rc<dyn SecurityBackend>,
}

impl Privacy {
    /// The page, bound to the config, indexer, and live OS security backend.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Rc<Self> {
        Self::with_security(desktop, Rc::new(RealSecurityBackend::default()))
    }

    /// The page with an injected [`SecurityBackend`] (for deterministic tests).
    #[must_use]
    pub fn with_security(desktop: &Rc<Desktop>, security: Rc<dyn SecurityBackend>) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop), security })
    }

    /// Plain-English security posture headline and score.
    #[must_use]
    pub fn security_score_text(&self) -> String {
        let p = self.security.posture();
        let score = p.score();
        match p.warnings().len() {
            0 => format!("{score} / 100 — All core protections active"),
            1 => format!("{score} / 100 — 1 recommendation below"),
            n => format!("{score} / 100 — {n} recommendations below"),
        }
    }

    /// Plain-English firewall status summary.
    #[must_use]
    pub fn firewall_status_text(&self) -> String {
        let zone = match self.security.default_firewall_zone().as_str() {
            "home" => "Private",
            _ => "Public",
        };
        match self.security.posture().firewall {
            FirewallState::Active { .. } => format!("Active ({zone})"),
            FirewallState::Inactive { .. } => "Inactive".to_owned(),
            FirewallState::Unknown => "Not active".to_owned(),
        }
    }

    /// Plain-English LUKS full-disk encryption status.
    #[must_use]
    pub fn encryption_status_text(&self) -> String {
        if self.security.posture().luks_encrypted {
            "LUKS full-disk encryption active".to_owned()
        } else {
            "Unencrypted (LUKS available at install)".to_owned()
        }
    }

    /// Plain-English Secure Boot & Linux Kernel Lockdown summary.
    #[must_use]
    pub fn boot_security_text(&self) -> String {
        let p = self.security.posture();
        let sb = match p.secure_boot {
            SecureBootState::Enabled => "Secure Boot: On",
            SecureBootState::Disabled => "Secure Boot: Off",
            SecureBootState::Unsupported => "Secure Boot: N/A",
        };
        let ld = match p.lockdown {
            LockdownMode::Integrity => "Lockdown: Integrity",
            LockdownMode::Confidentiality => "Lockdown: Confidential",
            LockdownMode::None => "Lockdown: Off",
            LockdownMode::Unknown => "Lockdown: Standard",
        };
        format!("{sb} · {ld}")
    }

    /// Rows listing each installed Flatpak app with 1-click sandbox permission toggles.
    #[must_use]
    pub fn flatpak_rows(&self) -> Vec<Row> {
        self.security
            .flatpak_apps()
            .into_iter()
            .map(|app| {
                let home_s = if app.has_home { "Home files: Allowed" } else { "Home files: Blocked" };
                let net_s = if app.has_network { "Network: Allowed" } else { "Network: Blocked" };
                let dev_s = if app.has_devices { "Devices: Allowed" } else { "Devices: Restricted" };
                let detail = if app.has_overrides {
                    format!("{} · {home_s} · {net_s} · {dev_s} (customized)", app.app_id)
                } else {
                    format!("{} · {home_s} · {net_s} · {dev_s}", app.app_id)
                };

                let mut actions = Vec::new();
                let b_home = Rc::clone(&self.security);
                let id_home = app.app_id.clone();
                let next_home = !app.has_home;
                actions.push(RowAction::new(if app.has_home { "Block files" } else { "Allow files" }, move || {
                    b_home.toggle_flatpak_perm(&id_home, "home", next_home)
                }));

                let b_net = Rc::clone(&self.security);
                let id_net = app.app_id.clone();
                let next_net = !app.has_network;
                actions.push(RowAction::new(if app.has_network { "Block net" } else { "Allow net" }, move || {
                    b_net.toggle_flatpak_perm(&id_net, "network", next_net)
                }));

                if app.has_overrides {
                    let b_reset = Rc::clone(&self.security);
                    let id_reset = app.app_id;
                    actions.push(RowAction::new("Reset", move || b_reset.reset_flatpak_app(&id_reset)));
                }

                Row::new(&app.name, &detail, actions, "application-x-executable-symbolic")
            })
            .collect()
    }

    /// The [search] settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn search(&self) -> Res<SearchConfig> {
        Ok(self.desktop.load()?.search)
    }

    /// Add a folder (absolute or ~/…) to `indexed_folders` or `excluded_folders`.
    ///
    /// # Errors
    /// Not a folder, or the config cannot be saved.
    pub fn add_folder(&self, key: &'static str, text: &str) -> Res<()> {
        let value = strip(text);
        if value.is_empty() {
            return Ok(());
        }
        let path = (value.starts_with('~') || value.starts_with('/'))
            .then(|| config::expand_home(value, &self.desktop.dirs.home).ok())
            .flatten();
        if !path.is_some_and(|p| p.is_dir()) {
            return Err(SettingError(format!("{value} is not a folder")));
        }
        let search = self.search()?;
        let mut current = if key == "indexed_folders" { search.indexed_folders } else { search.excluded_folders };
        if !current.iter().any(|f| f == value) {
            current.push(value.to_owned());
            self.desktop.set_config("search", key, &ConfigValue::List(current))?;
        }
        Ok(())
    }

    /// Forget which results were opened and when.
    ///
    /// # Errors
    /// The history cannot be removed.
    pub fn clear_usage(&self) -> Res<String> {
        let path = self.desktop.dirs.state_dir().join(USAGE_FILE);
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                Err(SettingError(python_os_error(&err, &path.to_string_lossy())))
            }
            _ => Ok("Usage history cleared".to_owned()),
        }
    }

    /// Ask the indexer to rescan everything.
    ///
    /// # Errors
    /// The indexer is not running, or it refused.
    pub fn rebuild(&self) -> Res<String> {
        let socket = self.desktop.dirs.socket(INDEXER).map_err(|err| SettingError(err.to_string()))?;
        match ipc::call(&socket, &Request::new("rebuild"), ipc::DEFAULT_TIMEOUT) {
            Ok(_) => Ok("The file index is being rebuilt".to_owned()),
            Err(IpcError::Io(_)) => {
                Err(SettingError::new("the file index is not running (systemctl --user start neodesk-indexer)"))
            }
            Err(err) => Err(SettingError(format!("the file index was not rebuilt: {err}"))),
        }
    }

    /// Browsers whose history is read.
    ///
    /// # Errors
    /// Not browsers NeoDesk reads, or the config cannot be saved.
    pub fn set_browsers(&self, names: Vec<String>) -> Res<()> {
        self.desktop.set_config("search", "browsers", &ConfigValue::List(names))
    }

    /// The browsers not read yet.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn browser_choices(&self) -> Res<Options> {
        let read = self.search()?.browsers;
        let mut found = options(&[NOTHING]);
        found.extend(
            BROWSERS.iter().filter(|b| !read.iter().any(|r| r == *b)).map(|b| ((*b).to_owned(), browser_name(b))),
        );
        Ok(found)
    }

    /// Read one more browser.
    ///
    /// # Errors
    /// As [`Self::set_browsers`].
    pub fn add_browser(&self, name: &str) -> Res<()> {
        if name.is_empty() {
            return Ok(());
        }
        let mut browsers = self.search()?.browsers;
        browsers.push(name.to_owned());
        self.set_browsers(browsers)
    }

    fn reader<T: 'static>(self: &Rc<Self>, f: fn(SearchConfig) -> T) -> crate::settings::controls::Get<T> {
        let page = Rc::clone(self);
        get(move || Ok(f(page.search()?)))
    }

    fn list_setter(&self, key: &'static str) -> crate::settings::controls::Set<Vec<String>> {
        let desktop = Rc::clone(&self.desktop);
        set(move |values: Vec<String>| desktop.set_config("search", key, &ConfigValue::List(values)))
    }

    fn folder_adder(self: &Rc<Self>, key: &'static str) -> crate::settings::controls::Set<String> {
        let page = Rc::clone(self);
        set(move |value: String| page.add_folder(key, &value))
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let p_score = Rc::clone(self);
        let s_fw_get = Rc::clone(&self.security);
        let s_fw_set = Rc::clone(&self.security);
        let s_zone_get = Rc::clone(&self.security);
        let s_zone_set = Rc::clone(&self.security);
        let s_dns_get = Rc::clone(&self.security);
        let s_dns_set = Rc::clone(&self.security);
        let p_luks = Rc::clone(self);
        let p_boot = Rc::clone(self);
        let s_ssh_get = Rc::clone(&self.security);
        let s_ssh_set = Rc::clone(&self.security);

        vec![
            Section::new(
                "System security",
                vec![
                    info("Security posture", get(move || Ok(p_score.security_score_text()))),
                    toggle(
                        "Firewall",
                        get(move || Ok(matches!(s_fw_get.posture().firewall, FirewallState::Active { .. }))),
                        set(move |on: bool| s_fw_set.set_firewall_enabled(on)),
                        "Blocks unsolicited incoming network traffic",
                    ),
                    choice(
                        "Default firewall zone",
                        always(|| {
                            options(&[
                                ("public", "Public (block incoming)"),
                                ("home", "Private / Home (local sharing)"),
                            ])
                        }),
                        get(move || {
                            let z = s_zone_get.default_firewall_zone();
                            Ok(if z == "home" { "home".to_owned() } else { "public".to_owned() })
                        }),
                        set(move |zone: String| s_zone_set.set_firewall_zone(&zone)),
                        "Applied automatically to newly connected networks; per-network profiles live in Network settings",
                    ),
                    choice(
                        "Encrypted Private DNS",
                        always(|| {
                            vec![
                                (PrivateDnsMode::Auto.as_str().to_owned(), PrivateDnsMode::Auto.label().to_owned()),
                                (
                                    PrivateDnsMode::Cloudflare.as_str().to_owned(),
                                    PrivateDnsMode::Cloudflare.label().to_owned(),
                                ),
                                (PrivateDnsMode::Quad9.as_str().to_owned(), PrivateDnsMode::Quad9.label().to_owned()),
                                (
                                    PrivateDnsMode::AdGuard.as_str().to_owned(),
                                    PrivateDnsMode::AdGuard.label().to_owned(),
                                ),
                            ]
                        }),
                        get(move || Ok(s_dns_get.dns_mode().as_str().to_owned())),
                        set(move |raw: String| {
                            let mode = PrivateDnsMode::parse(&raw)
                                .ok_or_else(|| SettingError(format!("unknown DNS mode '{raw}'")))?;
                            s_dns_set.set_dns_mode(mode)
                        }),
                        "Encrypts system-wide DNS lookups via DNS-over-TLS so ISPs and public Wi-Fi cannot inspect or tamper with them",
                    ),
                    info("Disk encryption", get(move || Ok(p_luks.encryption_status_text()))),
                    info("Boot & kernel", get(move || Ok(p_boot.boot_security_text()))),
                    toggle(
                        "SSH remote login server",
                        get(move || Ok(s_ssh_get.posture().sshd_active)),
                        set(move |on: bool| s_ssh_set.set_sshd_enabled(on)),
                        "Keep off unless you remotely connect into this machine over SSH",
                    ),
                ],
            ),
            Section::new(
                "Launcher",
                vec![
                    toggle(
                        "Web suggestions",
                        self.reader(|s| s.web_suggestions),
                        self.desktop.bool_setter("search", "web_suggestions"),
                        "While on, what you type in the launcher is sent to Google to suggest searches",
                    ),
                    toggle(
                        "Websites from browser history",
                        self.reader(|s| s.browser_history),
                        self.desktop.bool_setter("search", "browser_history"),
                        "Read locally, only while the launcher is open",
                    ),
                ],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (flatpaks, rebuilding, browsers, choices, adding, clearing) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![
            Section::new(
                "App permissions (Flatpak)",
                vec![rows(
                    "Sandboxed applications",
                    get(move || Ok(flatpaks.flatpak_rows())),
                    "No Flatpak applications installed — install apps from the App Store to manage per-app sandbox permissions here",
                    "Control each Flatpak app's access to your Home folder and network without extra tools",
                )],
            ),
            Section::new(
                "File index",
                vec![
                    items(
                        "Indexed folders",
                        self.reader(|s| s.indexed_folders),
                        self.list_setter("indexed_folders"),
                        None,
                        false,
                        "",
                    ),
                    text(
                        "Add an indexed folder",
                        always(String::new),
                        self.folder_adder("indexed_folders"),
                        "~/Projects",
                        "",
                    ),
                    items(
                        "Left out",
                        self.reader(|s| s.excluded_folders),
                        self.list_setter("excluded_folders"),
                        None,
                        false,
                        "",
                    ),
                    text(
                        "Leave a folder out",
                        always(String::new),
                        self.folder_adder("excluded_folders"),
                        "~/Private",
                        "",
                    ),
                    action("Rebuild the index", get(move || rebuilding.rebuild().map(Some)), "", false),
                ],
            ),
            Section::new(
                "Browsers",
                vec![
                    items(
                        "Browsers read",
                        self.reader(|s| s.browsers),
                        set(move |names: Vec<String>| browsers.set_browsers(names)),
                        Some(Rc::new(|b: &str| Ok(browser_name(b)))),
                        false,
                        "",
                    ),
                    choice(
                        "Read another browser",
                        get(move || choices.browser_choices()),
                        always(String::new),
                        set(move |name: String| adding.add_browser(&name)),
                        "",
                    ),
                ],
            ),
            Section::new(
                "History",
                vec![action(
                    "Clear usage history",
                    get(move || clearing.clear_usage().map(Some)),
                    "Results you opened often stop ranking higher",
                    true,
                )],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "privacy",
            "Security & privacy",
            "security-high-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::controls::Control;
    use crate::settings::personal::pages::appearance::tests::controls;
    use crate::settings::structure;

    struct FakeSecurity {
        firewall_on: RefCell<bool>,
        dns: RefCell<PrivateDnsMode>,
        zone: RefCell<String>,
        sshd: RefCell<bool>,
    }

    impl Default for FakeSecurity {
        fn default() -> Self {
            Self {
                firewall_on: RefCell::new(true),
                dns: RefCell::new(PrivateDnsMode::Auto),
                zone: RefCell::new("public".to_owned()),
                sshd: RefCell::new(false),
            }
        }
    }

    impl SecurityBackend for FakeSecurity {
        fn posture(&self) -> SecurityPosture {
            SecurityPosture {
                firewall: if *self.firewall_on.borrow() {
                    FirewallState::Active { backend: "firewalld".to_owned() }
                } else {
                    FirewallState::Inactive { backend: "firewalld".to_owned() }
                },
                secure_boot: SecureBootState::Enabled,
                lockdown: LockdownMode::Integrity,
                luks_encrypted: true,
                sshd_active: *self.sshd.borrow(),
            }
        }
        fn default_firewall_zone(&self) -> String {
            self.zone.borrow().clone()
        }
        fn dns_mode(&self) -> PrivateDnsMode {
            *self.dns.borrow()
        }
        fn set_firewall_enabled(&self, enabled: bool) -> Res<()> {
            *self.firewall_on.borrow_mut() = enabled;
            Ok(())
        }
        fn set_firewall_zone(&self, zone: &str) -> Res<()> {
            *self.zone.borrow_mut() = zone.to_owned();
            Ok(())
        }
        fn set_dns_mode(&self, mode: PrivateDnsMode) -> Res<()> {
            *self.dns.borrow_mut() = mode;
            Ok(())
        }
        fn set_sshd_enabled(&self, enabled: bool) -> Res<()> {
            *self.sshd.borrow_mut() = enabled;
            Ok(())
        }
        fn flatpak_apps(&self) -> Vec<FlatpakAppPerm> {
            vec![FlatpakAppPerm {
                app_id: "org.mozilla.firefox".to_owned(),
                name: "Firefox".to_owned(),
                has_home: true,
                has_network: true,
                has_devices: false,
                has_overrides: false,
            }]
        }
        fn toggle_flatpak_perm(&self, app_id: &str, perm: &str, enable: bool) -> Res<String> {
            Ok(format!("{app_id}:{perm}={enable}"))
        }
        fn reset_flatpak_app(&self, app_id: &str) -> Res<String> {
            Ok(format!("reset {app_id}"))
        }
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _home) = structure::desktop();
        let page = Privacy::with_security(&desktop, Rc::new(FakeSecurity::default()));
        assert_eq!(structure::render(&page.spec()), structure::golden("privacy"));
    }

    #[test]
    fn security_controls_and_flatpak_rows_work() {
        let (desktop, _home) = structure::desktop();
        let page = Privacy::with_security(&desktop, Rc::new(FakeSecurity::default()));
        assert!(page.security_score_text().starts_with("100 / 100"));
        assert!(page.firewall_status_text().contains("Active (Public)"));
        let rows = page.flatpak_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Firefox");
        assert_eq!(rows[0].actions[0].label, "Block files");
        assert_eq!(rows[0].actions[1].label, "Block net");
    }

    #[test]
    fn folders_browsers_history_and_the_index() {
        let (desktop, home) = structure::desktop();
        std::fs::create_dir(home.path().join("Projects")).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(home.path().join("notes.txt"), "x").unwrap_or_else(|err| panic!("{err}"));
        let page = Privacy::with_security(&desktop, Rc::new(FakeSecurity::default()));
        let found = controls(&page.spec());
        let Some(Control::Text(add)) = found.get("Add an indexed folder") else { panic!("no field") };
        assert_eq!((add.set)(" ~/Projects ".into()), Ok(()));
        assert_eq!((add.set)("~/Projects".into()), Ok(()));
        assert_eq!(desktop.load().map(|c| c.search.indexed_folders), Ok(vec!["~".into(), "~/Projects".into()]));
        for bad in ["Projects", "~/notes.txt", "~/Gone", "~nobody"] {
            assert_eq!(page.add_folder("excluded_folders", bad), Err(SettingError(format!("{bad} is not a folder"))));
        }
        assert_eq!(page.set_browsers(vec!["chromium".into()]), Ok(()));
        assert_eq!(page.browser_choices().map(|c| c.len()), Ok(BROWSERS.len()));
        let usage = desktop.dirs.state_dir().join(USAGE_FILE);
        std::fs::create_dir_all(desktop.dirs.state_dir()).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(&usage, "{}").unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(page.clear_usage(), Ok("Usage history cleared".to_owned()));
        assert!(!usage.exists());
        assert_eq!(
            page.rebuild(),
            Err(SettingError::new("the file index is not running (systemctl --user start neodesk-indexer)"))
        );
    }
}
