// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings → Users & accounts: current account details, local human accounts, and
//! Administrator-only Guest account & per-account restriction controls (`H283`).

use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};
use std::rc::Rc;

use neodesk_core::restrictions::{
    AccountRestrictions, AppRestrictionMode, WebRestrictionMode, current_local_clock, is_valid_restricted_username,
    normalize_app_id, normalize_domain, sanitize_policy_path,
};
use neodesk_pam::pin::PinKind;

use crate::settings::controls::build::{action, choice, group, info, rows, text, toggle};
use crate::settings::controls::{
    Control, Options, PageSpec, Res, Row, RowAction, Section, SettingError, always, get, options as fixed, set,
};
use crate::settings::system::backends::users::{LocalUser, UsersBackend};

const DAILY_LIMIT_PRESETS: [u32; 7] = [0, 30, 60, 90, 120, 180, 240];
const SESSION_LIMIT_PRESETS: [u32; 4] = [0, 30, 60, 120];
const BONUS_STEP_MINUTES: u32 = 15;

const EVERY_DAY: [&str; 7] = ["fri", "mon", "sat", "sun", "thu", "tue", "wed"];
const WEEKDAYS: [&str; 5] = ["fri", "mon", "thu", "tue", "wed"];
const WEEKENDS: [&str; 2] = ["sat", "sun"];

fn parse_list(raw: &str) -> Vec<String> {
    raw.split([',', '\n', '\r', ';']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn format_list(items: &[String]) -> String {
    items.join(", ")
}

fn format_minutes_label(minutes: u32) -> String {
    if minutes == 0 { "Unlimited".to_owned() } else { format!("{minutes} min") }
}

fn limit_options(presets: &[u32], current: u32) -> Options {
    let mut vals: Vec<u32> = presets.to_vec();
    if !vals.contains(&current) {
        vals.push(current);
        vals.sort_unstable();
    }
    vals.into_iter().map(|m| (m.to_string(), format_minutes_label(m))).collect()
}

fn start_hour_options() -> Options {
    (0_u8..=23).map(|h| (h.to_string(), format!("{h:02}:00"))).collect()
}

fn end_hour_options() -> Options {
    (1_u8..=24).map(|h| (h.to_string(), format!("{h:02}:00"))).collect()
}

fn days_preset_key(days: &[String]) -> &'static str {
    let mut sorted: Vec<String> = days.iter().map(|d| d.trim().to_ascii_lowercase()).collect();
    sorted.sort();
    sorted.dedup();
    let refs: Vec<&str> = sorted.iter().map(String::as_str).collect();
    if refs == WEEKDAYS {
        "weekdays"
    } else if refs == WEEKENDS {
        "weekends"
    } else {
        "every_day"
    }
}

fn days_from_preset(key: &str) -> Option<Vec<String>> {
    match key {
        "every_day" => Some(EVERY_DAY.iter().map(|d| (*d).to_owned()).collect()),
        "weekdays" => Some(WEEKDAYS.iter().map(|d| (*d).to_owned()).collect()),
        "weekends" => Some(WEEKENDS.iter().map(|d| (*d).to_owned()).collect()),
        _ => None,
    }
}

/// Users & accounts page bound to a [`UsersBackend`].
pub struct UsersPage {
    backend: Rc<dyn UsersBackend>,
    guest_pin_kind: Cell<PinKind>,
    selected_account: RefCell<Option<String>>,
}

impl UsersPage {
    /// Construct the page backed by `backend`.
    #[must_use]
    pub fn new(backend: Rc<dyn UsersBackend>) -> Rc<Self> {
        let initial_pin_kind = backend.guest_pin_meta().map_or(PinKind::Pin4, |m| m.kind);
        Rc::new(Self { backend, guest_pin_kind: Cell::new(initial_pin_kind), selected_account: RefCell::new(None) })
    }

    /// True strictly when the currently logged-in user is an Administrator (`wheel` / `sudo`).
    #[must_use]
    pub fn is_current_user_admin(&self) -> bool {
        self.backend.current_user().is_ok_and(|u| u.is_admin)
    }

    /// Every non-admin local account (`guest` first if present, followed by every Standard user).
    #[must_use]
    pub fn restricted_accounts(&self) -> Vec<LocalUser> {
        let mut accounts: Vec<LocalUser> = self
            .backend
            .local_users()
            .unwrap_or_default()
            .into_iter()
            .filter(|u| !u.is_admin && is_valid_restricted_username(&u.username))
            .collect();
        accounts.sort_by(|a, b| {
            let rank = |u: &LocalUser| u8::from(u.username != "guest");
            rank(a).cmp(&rank(b)).then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
        });
        accounts
    }

    /// Currently selected restricted account (auto-selects the first available non-admin user when unset).
    #[must_use]
    pub fn selected_account(&self) -> Option<String> {
        let accounts = self.restricted_accounts();
        let current = self.selected_account.borrow().clone();
        if let Some(ref chosen) = current
            && accounts.iter().any(|u| u.username == *chosen)
        {
            return current;
        }
        let next = accounts.first().map(|u| u.username.clone());
        self.selected_account.replace(next.clone());
        next
    }

    /// Select which non-admin account the restriction controls configure.
    ///
    /// # Errors
    /// The requested username is not an active Guest or Standard account.
    pub fn select_account(&self, username: &str) -> Res<()> {
        let accounts = self.restricted_accounts();
        if accounts.iter().any(|u| u.username == username) {
            self.selected_account.replace(Some(username.to_owned()));
            Ok(())
        } else {
            Err(SettingError(format!("'{username}' is not a manageable Guest or Standard account")))
        }
    }

    /// Human-readable status of the Guest account's login PIN.
    #[must_use]
    pub fn guest_pin_status(&self) -> String {
        self.backend.guest_pin_meta().map_or_else(
            || "Off (1-click passwordless login)".to_owned(),
            |meta| format!("Enabled ({})", meta.kind.label()),
        )
    }

    /// Format local human users as read-only rows.
    ///
    /// # Errors
    /// User database could not be read.
    pub fn user_rows(&self) -> Res<Vec<Row>> {
        let users = self.backend.local_users()?;
        Ok(users
            .into_iter()
            .map(|u| {
                let role = if u.is_admin {
                    "Administrator"
                } else if u.username == "guest" {
                    "Guest account"
                } else {
                    "Standard user"
                };
                Row::new(
                    &u.display_name,
                    &format!("{} · {} · UID {}", u.username, role, u.uid),
                    Vec::new(),
                    "avatar-default-symbolic",
                )
            })
            .collect())
    }

    fn guest_pin_rows(self: &Rc<Self>) -> Vec<Row> {
        let enabled = self.backend.guest_enabled().unwrap_or(false);
        let pin_meta = self.backend.guest_pin_meta();
        let detail = if !enabled {
            "Enable the Guest account above to use Guest login PIN protection".to_owned()
        } else if let Some(meta) = pin_meta {
            format!("Protected with {} — Guest login prompts for this PIN", meta.kind.label())
        } else {
            "No PIN set — anyone can sign into Guest with 1 click".to_owned()
        };
        let p_set = Rc::clone(self);
        let p_clear = Rc::clone(self);
        let mut actions = vec![
            RowAction::with_text("Set Guest PIN", "Enter new Guest PIN", move |candidate| {
                let kind = p_set.guest_pin_kind.get();
                p_set.backend.set_guest_pin(kind, &candidate)?;
                Ok(format!("Guest {} saved", kind.label()))
            })
            .secret(),
        ];
        if pin_meta.is_some() {
            actions.push(
                RowAction::new("Clear Guest PIN", move || {
                    p_clear.backend.clear_guest_pin()?;
                    Ok("Guest PIN cleared — Guest now uses 1-click login".to_owned())
                })
                .destructive(),
            );
        }
        vec![Row::new("Guest login PIN", &detail, actions, "dialog-password-symbolic")]
    }

    fn load_selected_policy(&self) -> AccountRestrictions {
        self.selected_account().map_or_else(AccountRestrictions::default, |u| self.backend.load_restrictions(&u))
    }

    fn update_selected_policy(&self, mutate: impl FnOnce(&mut AccountRestrictions) -> Res<()>) -> Res<()> {
        let Some(user) = self.selected_account() else {
            return Err(SettingError::new("Enable Guest or add a Standard account first"));
        };
        let mut policy = self.backend.load_restrictions(&user);
        let before = policy.clone().sanitized();
        mutate(&mut policy)?;
        let after = policy.sanitized();
        if after == before {
            return Ok(());
        }
        self.backend.save_restrictions(&user, &after)
    }

    /// Format today's live usage counter (`"Used today: X min (bonus +Y min)"`) for `username`.
    #[must_use]
    pub fn usage_summary(&self, username: &str) -> String {
        let usage = self.backend.load_usage(username);
        let (_, _, today) = current_local_clock();
        let (used, bonus) = if usage.date == today { (usage.used_minutes, usage.bonus_minutes) } else { (0, 0) };
        format!("Used today: {used} min (bonus +{bonus} min)")
    }

    fn selected_usage_summary(&self) -> String {
        self.selected_account()
            .map_or_else(|| "Used today: 0 min (bonus +0 min)".to_owned(), |u| self.usage_summary(&u))
    }

    fn account_selector_options(&self) -> Options {
        let accounts = self.restricted_accounts();
        if accounts.is_empty() {
            return fixed(&[("", "No Guest or Standard accounts")]);
        }
        accounts
            .into_iter()
            .map(|u| {
                let label = if u.username == "guest" {
                    "Guest (guest)".to_owned()
                } else if u.display_name == u.username {
                    format!("{} (Standard)", u.username)
                } else {
                    format!("{} ({})", u.display_name, u.username)
                };
                (u.username, label)
            })
            .collect()
    }

    fn time_action_rows(self: &Rc<Self>) -> Vec<Row> {
        let Some(user) = self.selected_account() else {
            return Vec::new();
        };
        let detail = self.usage_summary(&user);
        let p_bonus = Rc::clone(self);
        let p_reset = Rc::clone(self);
        vec![Row::new(
            &format!("Today's timer for {user}"),
            &detail,
            vec![
                RowAction::new("+15 min bonus today", move || {
                    let Some(target) = p_bonus.selected_account() else {
                        return Err(SettingError::new("No Guest or Standard account selected"));
                    };
                    p_bonus.backend.add_bonus_time(&target, BONUS_STEP_MINUTES)?;
                    Ok(format!("Added +{BONUS_STEP_MINUTES} min bonus time for {target} today"))
                }),
                RowAction::new("Reset today's timer", move || {
                    let Some(target) = p_reset.selected_account() else {
                        return Err(SettingError::new("No Guest or Standard account selected"));
                    };
                    p_reset.backend.reset_usage(&target)?;
                    Ok(format!("Reset today's screen-time counter for {target}"))
                })
                .destructive(),
            ],
            "preferences-system-time-symbolic",
        )]
    }

    fn account_controls(self: &Rc<Self>) -> Vec<Control> {
        let (p_opts, p_sel_g, p_sel_s, p_en_g, p_en_s) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![
            choice(
                "Account to configure",
                always(move || p_opts.account_selector_options()),
                always(move || p_sel_g.selected_account().unwrap_or_default()),
                set(move |user: String| p_sel_s.select_account(&user)),
                "Choose Guest or any Standard (non-administrator) account on this device",
            ),
            toggle(
                "Enable restrictions for selected account",
                always(move || p_en_g.load_selected_policy().enabled),
                set(move |on: bool| {
                    p_en_s.update_selected_policy(|policy| {
                        policy.enabled = on;
                        Ok(())
                    })
                }),
                "Enforces the app, hardware, website, file, and screen-time rules below (asks for administrator password)",
            ),
        ]
    }

    fn app_controls(self: &Rc<Self>) -> Vec<Control> {
        let app_mode_read = Rc::clone(self);
        let app_mode_write = Rc::clone(self);
        let allowed_list_read = Rc::clone(self);
        let allowed_list_write = Rc::clone(self);
        let denied_list_read = Rc::clone(self);
        let denied_list_write = Rc::clone(self);
        vec![
            choice(
                "Application access",
                always(|| {
                    fixed(&[
                        ("all", "All apps"),
                        ("allowlist", "Only allowed apps"),
                        ("blocklist", "Block selected apps"),
                    ])
                }),
                always(move || app_mode_read.load_selected_policy().app_mode.as_str().to_owned()),
                set(move |raw: String| {
                    let mode = AppRestrictionMode::parse(&raw)
                        .ok_or_else(|| SettingError(format!("unknown application mode '{raw}'")))?;
                    app_mode_write.update_selected_policy(|policy| {
                        policy.app_mode = mode;
                        Ok(())
                    })
                }),
                "Controls which applications appear and can launch (Settings remains accessible for account info)",
            ),
            text(
                "Allowed apps",
                always(move || format_list(&allowed_list_read.load_selected_policy().allowed_apps)),
                set(move |raw: String| {
                    let entries: Vec<String> =
                        parse_list(&raw).into_iter().map(|s| normalize_app_id(&s)).filter(|s| !s.is_empty()).collect();
                    allowed_list_write.update_selected_policy(|policy| {
                        policy.allowed_apps = entries;
                        Ok(())
                    })
                }),
                "firefox, org.neodesk.Calculator, steam",
                "Used in 'Only allowed apps' mode. Comma- or newline-separated app IDs or names (press Enter to save)",
            ),
            text(
                "Blocked apps",
                always(move || format_list(&denied_list_read.load_selected_policy().blocked_apps)),
                set(move |raw: String| {
                    let entries: Vec<String> =
                        parse_list(&raw).into_iter().map(|s| normalize_app_id(&s)).filter(|s| !s.is_empty()).collect();
                    denied_list_write.update_selected_policy(|policy| {
                        policy.blocked_apps = entries;
                        Ok(())
                    })
                }),
                "steam, discord, org.neodesk.Terminal",
                "Used in 'Block selected apps' mode. Comma- or newline-separated app IDs or names (press Enter to save)",
            ),
        ]
    }

    fn hardware_controls(self: &Rc<Self>) -> Vec<Control> {
        let usb_read = Rc::clone(self);
        let usb_write = Rc::clone(self);
        let cam_read = Rc::clone(self);
        let cam_write = Rc::clone(self);
        let mic_read = Rc::clone(self);
        let mic_write = Rc::clone(self);
        let bt_read = Rc::clone(self);
        let bt_write = Rc::clone(self);
        let print_read = Rc::clone(self);
        let print_write = Rc::clone(self);
        vec![
            toggle(
                "USB storage & external drives",
                always(move || usb_read.load_selected_policy().hardware.allow_usb_storage),
                set(move |on: bool| {
                    usb_write.update_selected_policy(|policy| {
                        policy.hardware.allow_usb_storage = on;
                        Ok(())
                    })
                }),
                "Allow mounting USB flash drives, SD cards, and external storage",
            ),
            toggle(
                "Camera",
                always(move || cam_read.load_selected_policy().hardware.allow_camera),
                set(move |on: bool| {
                    cam_write.update_selected_policy(|policy| {
                        policy.hardware.allow_camera = on;
                        Ok(())
                    })
                }),
                "Allow webcam and video capture access",
            ),
            toggle(
                "Microphone",
                always(move || mic_read.load_selected_policy().hardware.allow_microphone),
                set(move |on: bool| {
                    mic_write.update_selected_policy(|policy| {
                        policy.hardware.allow_microphone = on;
                        Ok(())
                    })
                }),
                "Allow microphone and audio capture access",
            ),
            toggle(
                "Bluetooth",
                always(move || bt_read.load_selected_policy().hardware.allow_bluetooth),
                set(move |on: bool| {
                    bt_write.update_selected_policy(|policy| {
                        policy.hardware.allow_bluetooth = on;
                        Ok(())
                    })
                }),
                "Allow Bluetooth pairing, audio devices, and file transfers",
            ),
            toggle(
                "Printers",
                always(move || print_read.load_selected_policy().hardware.allow_printers),
                set(move |on: bool| {
                    print_write.update_selected_policy(|policy| {
                        policy.hardware.allow_printers = on;
                        Ok(())
                    })
                }),
                "Allow printing and printer management",
            ),
        ]
    }

    fn website_controls(self: &Rc<Self>) -> Vec<Control> {
        let web_mode_read = Rc::clone(self);
        let web_mode_write = Rc::clone(self);
        let permit_sites_read = Rc::clone(self);
        let permit_sites_write = Rc::clone(self);
        let deny_sites_read = Rc::clone(self);
        let deny_sites_write = Rc::clone(self);
        vec![
            choice(
                "Website access",
                always(|| {
                    fixed(&[
                        ("unrestricted", "Unrestricted"),
                        ("allowlist", "Only allowed websites"),
                        ("blocklist", "Block listed websites"),
                        ("block_all", "Block all websites"),
                    ])
                }),
                always(move || web_mode_read.load_selected_policy().web_mode.as_str().to_owned()),
                set(move |raw: String| {
                    let mode = WebRestrictionMode::parse(&raw)
                        .ok_or_else(|| SettingError(format!("unknown website access mode '{raw}'")))?;
                    web_mode_write.update_selected_policy(|policy| {
                        policy.web_mode = mode;
                        Ok(())
                    })
                }),
                "OS-level per-account domain filter enforced across all browsers and apps",
            ),
            text(
                "Allowed websites",
                always(move || format_list(&permit_sites_read.load_selected_policy().allowed_domains)),
                set(move |raw: String| {
                    let mut domains = Vec::new();
                    for item in parse_list(&raw) {
                        let norm = normalize_domain(&item)
                            .ok_or_else(|| SettingError(format!("invalid domain '{item}' (e.g. wikipedia.org)")))?;
                        domains.push(norm);
                    }
                    permit_sites_write.update_selected_policy(|policy| {
                        policy.allowed_domains = domains;
                        Ok(())
                    })
                }),
                "wikipedia.org, khanacademy.org",
                "Used in 'Only allowed websites' mode. Matches domain and subdomains (press Enter to save)",
            ),
            text(
                "Blocked websites",
                always(move || format_list(&deny_sites_read.load_selected_policy().blocked_domains)),
                set(move |raw: String| {
                    let mut domains = Vec::new();
                    for item in parse_list(&raw) {
                        let norm = normalize_domain(&item)
                            .ok_or_else(|| SettingError(format!("invalid domain '{item}' (e.g. youtube.com)")))?;
                        domains.push(norm);
                    }
                    deny_sites_write.update_selected_policy(|policy| {
                        policy.blocked_domains = domains;
                        Ok(())
                    })
                }),
                "youtube.com, reddit.com",
                "Used in 'Block listed websites' mode. Matches domain and subdomains (press Enter to save)",
            ),
        ]
    }

    fn file_controls(self: &Rc<Self>) -> Vec<Control> {
        let ext_read = Rc::clone(self);
        let ext_write = Rc::clone(self);
        let readonly_read = Rc::clone(self);
        let readonly_write = Rc::clone(self);
        let deny_dirs_read = Rc::clone(self);
        let deny_dirs_write = Rc::clone(self);
        let shared_dirs_read = Rc::clone(self);
        let shared_dirs_write = Rc::clone(self);
        vec![
            toggle(
                "Allow external drives",
                always(move || ext_read.load_selected_policy().files.allow_external_drives),
                set(move |on: bool| {
                    ext_write.update_selected_policy(|policy| {
                        policy.files.allow_external_drives = on;
                        Ok(())
                    })
                }),
                "Show and allow opening removable drives in File Explorer",
            ),
            toggle(
                "Read-only personal files",
                always(move || readonly_read.load_selected_policy().files.read_only_files),
                set(move |on: bool| {
                    readonly_write.update_selected_policy(|policy| {
                        policy.files.read_only_files = on;
                        Ok(())
                    })
                }),
                "Prevent creating, renaming, or deleting personal files in this account",
            ),
            text(
                "Blocked folders",
                always(move || format_list(&deny_dirs_read.load_selected_policy().files.blocked_paths)),
                set(move |raw: String| {
                    let mut paths = Vec::new();
                    for item in parse_list(&raw) {
                        let clean = sanitize_policy_path(&item).ok_or_else(|| {
                            SettingError(format!("invalid folder path '{item}' (must be absolute, no '..')"))
                        })?;
                        paths.push(clean);
                    }
                    deny_dirs_write.update_selected_policy(|policy| {
                        policy.files.blocked_paths = paths;
                        Ok(())
                    })
                }),
                "/home/admin, /mnt/backup",
                "Absolute folder paths blocked for this account (comma-separated, press Enter to save)",
            ),
            text(
                "Allowed shared folders",
                always(move || format_list(&shared_dirs_read.load_selected_policy().files.allowed_paths)),
                set(move |raw: String| {
                    let mut paths = Vec::new();
                    for item in parse_list(&raw) {
                        let clean = sanitize_policy_path(&item).ok_or_else(|| {
                            SettingError(format!("invalid folder path '{item}' (must be absolute, no '..')"))
                        })?;
                        paths.push(clean);
                    }
                    shared_dirs_write.update_selected_policy(|policy| {
                        policy.files.allowed_paths = paths;
                        Ok(())
                    })
                }),
                "/home/shared, /home/admin/Public",
                "Absolute shared folder paths explicitly permitted even inside blocked parents (press Enter to save)",
            ),
        ]
    }

    #[allow(clippy::too_many_lines)] // declarative list of related screen-time & schedule controls
    fn time_controls(self: &Rc<Self>) -> Vec<Control> {
        let daily_opts = Rc::clone(self);
        let daily_read = Rc::clone(self);
        let daily_write = Rc::clone(self);
        let session_opts = Rc::clone(self);
        let session_read = Rc::clone(self);
        let session_write = Rc::clone(self);
        let schedule_read = Rc::clone(self);
        let schedule_write = Rc::clone(self);
        let begin_hour_read = Rc::clone(self);
        let begin_hour_write = Rc::clone(self);
        let finish_hour_read = Rc::clone(self);
        let finish_hour_write = Rc::clone(self);
        let weekday_read = Rc::clone(self);
        let weekday_write = Rc::clone(self);
        let usage_read = Rc::clone(self);
        let timer_rows_read = Rc::clone(self);
        vec![
            choice(
                "Daily time limit",
                always(move || {
                    limit_options(&DAILY_LIMIT_PRESETS, daily_opts.load_selected_policy().time.daily_limit_minutes)
                }),
                always(move || daily_read.load_selected_policy().time.daily_limit_minutes.to_string()),
                set(move |raw: String| {
                    let mins = raw.parse::<u32>().map_err(|_| SettingError(format!("invalid daily limit '{raw}'")))?;
                    daily_write.update_selected_policy(|policy| {
                        policy.time.daily_limit_minutes = mins;
                        Ok(())
                    })
                }),
                "Maximum total logged-in screen time per calendar day",
            ),
            choice(
                "Per-session time limit",
                always(move || {
                    limit_options(
                        &SESSION_LIMIT_PRESETS,
                        session_opts.load_selected_policy().time.session_limit_minutes,
                    )
                }),
                always(move || session_read.load_selected_policy().time.session_limit_minutes.to_string()),
                set(move |raw: String| {
                    let mins =
                        raw.parse::<u32>().map_err(|_| SettingError(format!("invalid session limit '{raw}'")))?;
                    session_write.update_selected_policy(|policy| {
                        policy.time.session_limit_minutes = mins;
                        Ok(())
                    })
                }),
                "Maximum continuous duration for a single login session",
            ),
            toggle(
                "Restrict allowed hours",
                always(move || schedule_read.load_selected_policy().time.schedule_enabled),
                set(move |on: bool| {
                    schedule_write.update_selected_policy(|policy| {
                        policy.time.schedule_enabled = on;
                        Ok(())
                    })
                }),
                "Only allow signing in and using this account during the scheduled hours and days below",
            ),
            choice(
                "Start hour",
                always(start_hour_options),
                always(move || begin_hour_read.load_selected_policy().time.start_hour.to_string()),
                set(move |raw: String| {
                    let hour = raw
                        .parse::<u8>()
                        .ok()
                        .filter(|&h| h <= 23)
                        .ok_or_else(|| SettingError(format!("invalid start hour '{raw}'")))?;
                    begin_hour_write.update_selected_policy(|policy| {
                        policy.time.start_hour = hour;
                        Ok(())
                    })
                }),
                "Earliest local hour allowed when schedule restrictions are enabled",
            ),
            choice(
                "End hour",
                always(end_hour_options),
                always(move || finish_hour_read.load_selected_policy().time.end_hour.to_string()),
                set(move |raw: String| {
                    let hour = raw
                        .parse::<u8>()
                        .ok()
                        .filter(|&h| (1..=24).contains(&h))
                        .ok_or_else(|| SettingError(format!("invalid end hour '{raw}'")))?;
                    finish_hour_write.update_selected_policy(|policy| {
                        policy.time.end_hour = hour;
                        Ok(())
                    })
                }),
                "Latest local hour allowed when schedule restrictions are enabled",
            ),
            choice(
                "Allowed days",
                always(|| {
                    fixed(&[
                        ("every_day", "Every day"),
                        ("weekdays", "Weekdays (Mon–Fri)"),
                        ("weekends", "Weekends (Sat–Sun)"),
                    ])
                }),
                always(move || days_preset_key(&weekday_read.load_selected_policy().time.allowed_days).to_owned()),
                set(move |raw: String| {
                    let days = days_from_preset(&raw)
                        .ok_or_else(|| SettingError(format!("unknown allowed-days preset '{raw}'")))?;
                    weekday_write.update_selected_policy(|policy| {
                        policy.time.allowed_days = days;
                        Ok(())
                    })
                }),
                "Days of the week when this account may sign in",
            ),
            info("Used today", always(move || usage_read.selected_usage_summary())),
            rows(
                "Screen-time actions",
                always(move || timer_rows_read.time_action_rows()),
                "Select a Guest or Standard account to manage today's timer",
                "Grant extra time or reset today's counter (asks for administrator password)",
            ),
        ]
    }

    fn all_restriction_controls(self: &Rc<Self>) -> Vec<Control> {
        let mut out = Vec::new();
        out.extend(self.account_controls());
        out.extend(self.app_controls());
        out.extend(self.hardware_controls());
        out.extend(self.website_controls());
        out.extend(self.file_controls());
        out.extend(self.time_controls());
        out
    }

    fn guest_section(self: &Rc<Self>) -> Section {
        let (p_en_g, p_en_s, p_stat, p_kind_g, p_kind_s, p_rows) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        Section::new(
            "Guest account",
            vec![
                toggle(
                    "Enable Guest account",
                    get(move || p_en_g.backend.guest_enabled()),
                    set(move |on: bool| p_en_s.backend.set_guest_enabled(on)),
                    "Provides a dedicated Guest login account on the login screen (asks for administrator password)",
                ),
                info("Guest PIN status", always(move || p_stat.guest_pin_status())),
                choice(
                    "Guest PIN format",
                    always(|| {
                        fixed(&[
                            ("pin4", "4-digit PIN"),
                            ("pin6", "6-digit PIN"),
                            ("alphanumeric", "Alphanumeric (with letters)"),
                        ])
                    }),
                    always(move || p_kind_g.guest_pin_kind.get().as_str().to_owned()),
                    set(move |raw: String| {
                        let kind =
                            PinKind::parse(&raw).ok_or_else(|| SettingError(format!("unknown PIN format '{raw}'")))?;
                        p_kind_s.guest_pin_kind.set(kind);
                        Ok(())
                    }),
                    "Format required when setting a Guest login PIN",
                ),
                rows(
                    "Guest PIN protection",
                    always(move || p_rows.guest_pin_rows()),
                    "Guest PIN controls unavailable",
                    "Protect the Guest account from unwanted entry with a PIN, or clear it for 1-click access",
                ),
            ],
        )
    }

    /// Build every Settings section for the current user (Admin accounts see Guest & Account Restrictions;
    /// Standard and Guest accounts never see admin restriction controls).
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (b_name, b_user, b_role, b_shell, p_list) = (
            Rc::clone(&self.backend),
            Rc::clone(&self.backend),
            Rc::clone(&self.backend),
            Rc::clone(&self.backend),
            Rc::clone(self),
        );
        let mut sections = vec![
            Section::new(
                "Your account",
                vec![
                    info("Display name", get(move || Ok(b_name.current_user()?.display_name))),
                    info("Username", get(move || Ok(b_user.current_user()?.username))),
                    info(
                        "Account type",
                        get(move || {
                            let user = b_role.current_user()?;
                            Ok(if user.is_admin {
                                "Administrator".to_owned()
                            } else if user.username == "guest" {
                                "Guest account".to_owned()
                            } else {
                                "Standard user".to_owned()
                            })
                        }),
                    ),
                    info("Login shell", get(move || Ok(b_shell.current_user()?.shell))),
                ],
            ),
            Section::new(
                "Local accounts",
                vec![rows(
                    "Accounts on this device",
                    get(move || p_list.user_rows()),
                    "No local accounts found",
                    "Human accounts with interactive login shells",
                )],
            ),
        ];

        // CRITICAL: Guest account management & per-account restrictions are strictly Administrator-only.
        if self.is_current_user_admin() {
            sections.push(self.guest_section());
            if self.restricted_accounts().is_empty() {
                let p_dyn = Rc::clone(self);
                sections.push(Section::new(
                    "Account restrictions",
                    vec![group(
                        "Guest & Standard account restrictions",
                        always(move || {
                            if p_dyn.restricted_accounts().is_empty() {
                                vec![info(
                                    "No Guest or Standard accounts",
                                    always(|| {
                                        "Enable the Guest account above or add a Standard (non-administrator) user to configure app, hardware, website, file, and screen-time restrictions."
                                            .to_owned()
                                    }),
                                )]
                            } else {
                                p_dyn.all_restriction_controls()
                            }
                        }),
                        "",
                        "Configure per-account restrictions for Guest and Standard accounts on this device",
                    )],
                ));
            } else {
                sections.push(Section::new("Account restrictions", self.account_controls()));
                sections.push(Section::new("Allowed applications", self.app_controls()));
                sections.push(Section::new("Hardware access", self.hardware_controls()));
                sections.push(Section::new("Website access", self.website_controls()));
                sections.push(Section::new("File & folder access", self.file_controls()));
                sections.push(Section::new("Time limits & schedule", self.time_controls()));
            }
        }

        sections.push(Section::new(
            "Transfer & Restore",
            vec![action(
                "Transfer & restore",
                get(|| {
                    Command::new("neodesk-setup")
                        .arg("--restore")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .map(|_| Some("Transfer Assistant opened".to_owned()))
                        .map_err(|err| SettingError(format!("could not launch Transfer Assistant: {err}")))
                }),
                "Restore user accounts, personal files, browser profiles, app settings, and apps from a Windows drive, Mac drive, Time Machine backup, or encrypted volume.",
                false,
            )],
        ));
        sections
    }

    /// Build the [`PageSpec`] for Settings.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        PageSpec::basic_only("users", "Users & accounts", "system-users-symbolic", move || page.basic())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;

    use neodesk_core::restrictions::UsageRecord;
    use neodesk_pam::pin::PinMeta;

    use super::*;
    use crate::settings::system::backends::test_support::Found;
    use crate::settings::system::backends::users::render_restrictions_toml;

    struct FakeUsers {
        current: String,
        users: RefCell<Vec<LocalUser>>,
        guest_pin: RefCell<Option<PinMeta>>,
        restrictions_dir: tempfile::TempDir,
        usage: RefCell<HashMap<String, UsageRecord>>,
        helper_log: RefCell<Vec<String>>,
    }

    impl FakeUsers {
        fn new(current: &str, users: Vec<LocalUser>) -> Rc<Self> {
            Rc::new(Self {
                current: current.to_owned(),
                users: RefCell::new(users),
                guest_pin: RefCell::new(None),
                restrictions_dir: tempfile::tempdir().expect("tempdir"),
                usage: RefCell::new(HashMap::new()),
                helper_log: RefCell::new(Vec::new()),
            })
        }
    }

    impl UsersBackend for FakeUsers {
        fn current_user(&self) -> Res<LocalUser> {
            self.users
                .borrow()
                .iter()
                .find(|u| u.username == self.current)
                .cloned()
                .ok_or_else(|| SettingError::new("current user not found"))
        }

        fn local_users(&self) -> Res<Vec<LocalUser>> {
            Ok(self.users.borrow().clone())
        }

        fn set_guest_enabled(&self, enabled: bool) -> Res<()> {
            self.helper_log.borrow_mut().push(if enabled { "enable-guest" } else { "disable-guest" }.to_owned());
            let mut users = self.users.borrow_mut();
            users.retain(|u| u.username != "guest");
            if enabled {
                users.push(LocalUser {
                    username: "guest".to_owned(),
                    display_name: "Guest".to_owned(),
                    uid: 1099,
                    home: "/home/guest".to_owned(),
                    shell: "/bin/bash".to_owned(),
                    is_admin: false,
                });
            }
            Ok(())
        }

        fn guest_pin_meta(&self) -> Option<PinMeta> {
            *self.guest_pin.borrow()
        }

        fn set_guest_pin(&self, kind: PinKind, pin_text: &str) -> Res<()> {
            neodesk_pam::pin::validate_pin(kind, pin_text).map_err(SettingError)?;
            self.guest_pin.replace(Some(PinMeta { enabled: true, kind }));
            self.helper_log.borrow_mut().push(format!("pin-set guest {}", kind.as_str()));
            Ok(())
        }

        fn clear_guest_pin(&self) -> Res<()> {
            self.guest_pin.replace(None);
            self.helper_log.borrow_mut().push("pin-clear guest".to_owned());
            Ok(())
        }

        fn load_restrictions(&self, username: &str) -> AccountRestrictions {
            AccountRestrictions::load_from(self.restrictions_dir.path(), username)
        }

        fn save_restrictions(&self, username: &str, policy: &AccountRestrictions) -> Res<()> {
            let toml = render_restrictions_toml(policy);
            fs::write(self.restrictions_dir.path().join(format!("{username}.toml")), toml)
                .map_err(|err| SettingError(err.to_string()))?;
            self.helper_log.borrow_mut().push(format!("set-restrictions {username}"));
            Ok(())
        }

        fn load_usage(&self, username: &str) -> UsageRecord {
            self.usage.borrow().get(username).cloned().unwrap_or_default()
        }

        fn add_bonus_time(&self, username: &str, minutes: u32) -> Res<()> {
            let (_, _, today) = current_local_clock();
            let mut map = self.usage.borrow_mut();
            let rec = map.entry(username.to_owned()).or_insert_with(|| UsageRecord {
                date: today.clone(),
                used_minutes: 0,
                bonus_minutes: 0,
                session_minutes: 0,
            });
            rec.date = today;
            rec.bonus_minutes = rec.bonus_minutes.saturating_add(minutes);
            self.helper_log.borrow_mut().push(format!("add-bonus-time {username} {minutes}"));
            Ok(())
        }

        fn reset_usage(&self, username: &str) -> Res<()> {
            let (_, _, today) = current_local_clock();
            self.usage.borrow_mut().insert(
                username.to_owned(),
                UsageRecord { date: today, used_minutes: 0, bonus_minutes: 0, session_minutes: 0 },
            );
            self.helper_log.borrow_mut().push(format!("reset-usage {username}"));
            Ok(())
        }
    }

    fn sample_users() -> Vec<LocalUser> {
        vec![
            LocalUser {
                username: "alice".to_owned(),
                display_name: "Alice".to_owned(),
                uid: 1000,
                home: "/home/alice".to_owned(),
                shell: "/bin/bash".to_owned(),
                is_admin: true,
            },
            LocalUser {
                username: "bob".to_owned(),
                display_name: "Bob".to_owned(),
                uid: 1001,
                home: "/home/bob".to_owned(),
                shell: "/bin/bash".to_owned(),
                is_admin: false,
            },
            LocalUser {
                username: "guest".to_owned(),
                display_name: "Guest".to_owned(),
                uid: 1002,
                home: "/home/guest".to_owned(),
                shell: "/bin/bash".to_owned(),
                is_admin: false,
            },
        ]
    }

    #[test]
    fn users_page_formats_admin_and_standard_rows() {
        let backend = FakeUsers::new("alice", sample_users()[..2].to_vec());
        let page = UsersPage::new(backend);
        let list = page.user_rows().expect("rows");
        assert_eq!(list.len(), 2);
        assert!(list[0].detail.contains("Administrator"));
        assert!(list[1].detail.contains("Standard user"));
    }

    #[test]
    fn standard_and_guest_accounts_never_see_admin_restriction_controls() {
        for user in ["bob", "guest"] {
            let backend = FakeUsers::new(user, sample_users());
            let page = UsersPage::new(backend);
            assert!(!page.is_current_user_admin());
            let sections = page.basic();
            let titles: Vec<&str> = sections.iter().map(|s| s.title.as_str()).collect();
            assert_eq!(titles, vec!["Your account", "Local accounts", "Transfer & Restore"]);
            let found = Found::of(sections);
            assert!(!found.has("Enable Guest account"));
            assert!(!found.has("Account to configure"));
            assert!(!found.has("Enable restrictions for selected account"));
            assert!(!found.has("Website access"));
            assert!(!found.has("Daily time limit"));
        }
    }

    #[test]
    fn admin_without_guest_or_standard_user_shows_info_row_until_guest_enabled() {
        let admin_only = vec![sample_users()[0].clone()];
        let backend = FakeUsers::new("alice", admin_only);
        let page = UsersPage::new(Rc::clone(&backend) as Rc<dyn UsersBackend>);
        let sections = page.basic();
        let found = Found::of(sections);
        assert!(found.has("Enable Guest account"));
        let grp = match found.0.get("Guest & Standard account restrictions") {
            Some(Control::Group(g)) => Some(g),
            _ => None,
        }
        .expect("expected Group control");
        let empty_children = (grp.controls)().expect("controls");
        assert_eq!(empty_children.len(), 1);
        assert_eq!(empty_children[0].label(), "No Guest or Standard accounts");

        // Enabling Guest populates the restriction controls dynamically.
        (found.toggle("Enable Guest account").set)(true).expect("enable guest");
        assert!(backend.guest_enabled().expect("guest enabled"));
        let active_children = (grp.controls)().expect("controls after enable");
        assert!(active_children.iter().any(|c| c.label() == "Account to configure"));
        assert!(active_children.iter().any(|c| c.label() == "Enable restrictions for selected account"));
    }

    #[test]
    fn admin_restriction_controls_round_trip_all_sections_and_time_actions() {
        let backend = FakeUsers::new("alice", sample_users());
        let (_, _, today) = current_local_clock();
        backend.usage.borrow_mut().insert(
            "guest".to_owned(),
            UsageRecord { date: today, used_minutes: 42, bonus_minutes: 0, session_minutes: 15 },
        );
        let page = UsersPage::new(Rc::clone(&backend) as Rc<dyn UsersBackend>);
        let found = Found::of(page.basic());

        // Guest is prioritized first in the restricted account selector.
        assert_eq!((found.choice("Account to configure").get)().expect("selected"), "guest");
        assert_eq!((found.info("Used today").get)().expect("usage"), "Used today: 42 min (bonus +0 min)");

        // Toggle Guest PIN set & clear.
        assert_eq!((found.info("Guest PIN status").get)().expect("pin status"), "Off (1-click passwordless login)");
        let pin_rows = (found.rows("Guest PIN protection").rows)().expect("pin rows");
        (pin_rows[0].actions[0].run)("1234".to_owned()).expect("set pin");
        assert_eq!((found.info("Guest PIN status").get)().expect("pin status"), "Enabled (4-digit PIN)");
        let pin_rows = (found.rows("Guest PIN protection").rows)().expect("pin rows after set");
        assert_eq!(pin_rows[0].actions.len(), 2);
        (pin_rows[0].actions[1].run)(String::new()).expect("clear pin");
        assert_eq!((found.info("Guest PIN status").get)().expect("pin status"), "Off (1-click passwordless login)");

        // Configure every restriction category for Guest and verify TOML round-trip.
        (found.toggle("Enable restrictions for selected account").set)(true).expect("enable");
        (found.choice("Application access").set)("allowlist".to_owned()).expect("app mode");
        (found.text("Allowed apps").set)("firefox, org.neodesk.Calculator".to_owned()).expect("allowed apps");
        (found.text("Blocked apps").set)("steam".to_owned()).expect("blocked apps");
        (found.toggle("USB storage & external drives").set)(false).expect("usb");
        (found.toggle("Camera").set)(false).expect("cam");
        (found.toggle("Microphone").set)(false).expect("mic");
        (found.toggle("Bluetooth").set)(false).expect("bt");
        (found.toggle("Printers").set)(false).expect("printers");
        (found.choice("Website access").set)("allowlist".to_owned()).expect("web mode");
        (found.text("Allowed websites").set)("wikipedia.org, khanacademy.org".to_owned()).expect("allowed web");
        (found.text("Blocked websites").set)("youtube.com".to_owned()).expect("blocked web");
        (found.toggle("Allow external drives").set)(false).expect("ext drives");
        (found.toggle("Read-only personal files").set)(true).expect("ro files");
        (found.text("Blocked folders").set)("/home/alice".to_owned()).expect("blocked dirs");
        (found.text("Allowed shared folders").set)("/home/alice/Public".to_owned()).expect("allowed dirs");
        (found.choice("Daily time limit").set)("60".to_owned()).expect("daily");
        (found.choice("Per-session time limit").set)("30".to_owned()).expect("session");
        (found.toggle("Restrict allowed hours").set)(true).expect("schedule");
        (found.choice("Start hour").set)("9".to_owned()).expect("start");
        (found.choice("End hour").set)("19".to_owned()).expect("end");
        (found.choice("Allowed days").set)("weekdays".to_owned()).expect("days");

        // Invalid domain & path entries fail cleanly with descriptive errors.
        assert!((found.text("Allowed websites").set)("not a domain".to_owned()).is_err());
        assert!((found.text("Blocked folders").set)("relative/path".to_owned()).is_err());

        let saved = backend.load_restrictions("guest");
        assert!(saved.enabled);
        assert_eq!(saved.app_mode, AppRestrictionMode::Allowlist);
        assert_eq!(saved.allowed_apps, vec!["firefox", "org.neodesk.calculator"]);
        assert_eq!(saved.blocked_apps, vec!["steam"]);
        assert!(!saved.hardware.allow_usb_storage);
        assert!(!saved.hardware.allow_camera);
        assert!(!saved.hardware.allow_microphone);
        assert!(!saved.hardware.allow_bluetooth);
        assert!(!saved.hardware.allow_printers);
        assert_eq!(saved.web_mode, WebRestrictionMode::Allowlist);
        assert_eq!(saved.allowed_domains, vec!["khanacademy.org", "wikipedia.org"]);
        assert_eq!(saved.blocked_domains, vec!["youtube.com"]);
        assert!(!saved.files.allow_external_drives);
        assert!(saved.files.read_only_files);
        assert_eq!(saved.files.blocked_paths, vec!["/home/alice"]);
        assert_eq!(saved.files.allowed_paths, vec!["/home/alice/Public"]);
        assert_eq!(saved.time.daily_limit_minutes, 60);
        assert_eq!(saved.time.session_limit_minutes, 30);
        assert!(saved.time.schedule_enabled);
        assert_eq!(saved.time.start_hour, 9);
        assert_eq!(saved.time.end_hour, 19);
        assert_eq!(days_preset_key(&saved.time.allowed_days), "weekdays");

        // +15 min bonus & Reset today's timer update live usage readout immediately.
        let time_rows = (found.rows("Screen-time actions").rows)().expect("time rows");
        (time_rows[0].actions[0].run)(String::new()).expect("bonus");
        assert_eq!((found.info("Used today").get)().expect("usage after bonus"), "Used today: 42 min (bonus +15 min)");
        (time_rows[0].actions[1].run)(String::new()).expect("reset");
        assert_eq!((found.info("Used today").get)().expect("usage after reset"), "Used today: 0 min (bonus +0 min)");

        // Switching to Standard user 'bob' isolates policies cleanly per account.
        (found.choice("Account to configure").set)("bob".to_owned()).expect("select bob");
        assert!(!(found.toggle("Enable restrictions for selected account").get)().expect("bob unrestricted"));
        (found.toggle("Enable restrictions for selected account").set)(true).expect("enable bob");
        assert!(backend.load_restrictions("bob").enabled);
        assert!(backend.load_restrictions("guest").enabled);
    }
}
