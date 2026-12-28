// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-shell`: NeoDesk's resident desktop process (`neodesk warm` runs it; `neodesk-warm.service` starts it).
//!
//! It serves `$XDG_RUNTIME_DIR/neodesk-warm.sock` with the Python warm host's requests and replies. If the compositor
//! goes away, GTK closes the display and the process exits so systemd starts a fresh one; SIGTERM and SIGINT end it
//! cleanly (the socket is removed).

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::process::ExitCode;
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use neodesk_core::ipc::{self, Listening};
use neodesk_core::paths;
use neodesk_shell::shell::Shell;

const APP_ID: &str = "org.neodesk.Warm";

fn fail(message: &str) -> ExitCode {
    glib::g_critical!("neodesk-shell", "{message}");
    ExitCode::FAILURE
}

/// `neodesk-shell osd ACTION`: a key's change without the desktop process (it is not running), as `neodesk osd`
/// makes it then; no card is shown.
fn osd_without_host(action: &str) -> ExitCode {
    match neodesk_shell::osd::without_host(action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            let mut stderr = std::io::stderr().lock();
            let _ = std::io::Write::write_fmt(&mut stderr, format_args!("neodesk: osd {action}: {err}\n"));
            ExitCode::FAILURE
        }
    }
}

fn write_line(to_stderr: bool, msg: &str) {
    if to_stderr {
        let mut stderr = std::io::stderr().lock();
        let _ = std::io::Write::write_fmt(&mut stderr, format_args!("{msg}\n"));
    } else {
        let mut stdout = std::io::stdout().lock();
        let _ = std::io::Write::write_fmt(&mut stdout, format_args!("{msg}\n"));
    }
}

fn report_onedrive(
    action: &str,
    quiet: bool,
    res: Result<neodesk_services::onedrive::OneDriveStatus, String>,
) -> ExitCode {
    match res {
        Ok(status) => {
            if !quiet {
                write_line(false, &status.message);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            write_line(true, &format!("neodesk-shell: onedrive {action}: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// `neodesk-shell onedrive <status|sync|connect|disconnect|add-folder|remove-folder>`: headless CLI for
/// Microsoft `OneDrive` sync (`neodesk-onedrive.service` & user/Settings commands) without starting GTK.
fn onedrive_cli(args: &[String]) -> ExitCode {
    let dirs = match paths::resolve() {
        Ok(d) => d,
        Err(err) => {
            write_line(true, &format!("neodesk-shell: onedrive: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let sub = args.first().map_or("status", String::as_str);
    let quiet = args.iter().any(|a| a == "--quiet" || a == "-q");
    match sub {
        "status" => {
            if let Ok(json) = serde_json::to_string_pretty(&neodesk_services::onedrive::read_status(&dirs)) {
                write_line(false, &json);
            }
            ExitCode::SUCCESS
        }
        "sync" => {
            let cfg = neodesk_services::onedrive::load_config(&dirs);
            if !neodesk_services::onedrive::is_remote_configured(&dirs, &cfg.remote_name) || !cfg.enabled {
                if !quiet {
                    write_line(false, "OneDrive is not connected or sync is paused.");
                }
                return ExitCode::SUCCESS;
            }
            report_onedrive("sync", quiet, neodesk_services::onedrive::sync_now(&dirs))
        }
        "connect" => report_onedrive("connect", false, neodesk_services::onedrive::connect_interactive(&dirs)),
        "disconnect" => report_onedrive("disconnect", false, neodesk_services::onedrive::disconnect(&dirs)),
        "add-folder" | "remove-folder" => {
            let Some(folder) = args.get(1) else {
                write_line(true, &format!("usage: neodesk-shell onedrive {sub} <folder>"));
                return ExitCode::from(2);
            };
            let res = if sub == "add-folder" {
                neodesk_services::onedrive::add_backup_folder(&dirs, folder)
            } else {
                neodesk_services::onedrive::remove_backup_folder(&dirs, folder)
            };
            match res {
                Ok(_) => ExitCode::SUCCESS,
                Err(err) => {
                    write_line(true, &format!("neodesk-shell: onedrive: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        other => {
            write_line(true, &format!("neodesk-shell: unknown onedrive action '{other}'"));
            ExitCode::from(2)
        }
    }
}

/// `neodesk-shell accounts <list|sign-in|sync|add-event|remove|configure-google>`: headless CLI for
/// OS-wide Google, Microsoft (Azure Entra ID), and Apple accounts, OAuth 2.0 tokens, and Calendar sync (`H265`).
#[allow(clippy::too_many_lines)]
fn accounts_cli(args: &[String]) -> ExitCode {
    use neodesk_services::calendar::{
        Account, CalendarStore, Keyring as _, Provider, SecretServiceKeyring, oauth, sync as cal_sync,
    };

    let dirs = match paths::resolve() {
        Ok(d) => d,
        Err(err) => {
            write_line(true, &format!("neodesk accounts: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let sub = args.first().map_or("list", String::as_str);
    match sub {
        "list" => {
            let as_json = args.iter().any(|a| a == "--json");
            let accounts = CalendarStore::open_default().and_then(|s| s.accounts()).unwrap_or_default();
            let ms_ready = oauth::OAuthConfig::for_provider(Provider::Microsoft, "", &dirs.config_home).is_ok();
            let google_ready = oauth::OAuthConfig::for_provider(Provider::Google, "", &dirs.config_home).is_ok();
            if as_json {
                let payload = serde_json::json!({
                    "providers": {
                        "microsoft_oauth_ready": ms_ready,
                        "microsoft_client_id": oauth::DEFAULT_MICROSOFT_CLIENT_ID,
                        "google_oauth_ready": google_ready,
                    },
                    "accounts": accounts.iter().map(|a| serde_json::json!({
                        "id": a.id,
                        "provider": a.provider.key(),
                        "label": a.label,
                        "username": a.username,
                        "enabled": a.enabled,
                        "last_sync": a.last_sync,
                        "last_error": a.last_error,
                    })).collect::<Vec<_>>(),
                });
                if let Ok(text) = serde_json::to_string_pretty(&payload) {
                    write_line(false, &text);
                }
                return ExitCode::SUCCESS;
            }
            write_line(
                false,
                &format!(
                    "OAuth Providers:\n  Microsoft (Entra ID / Outlook / Store / OneDrive): {}\n  Google (Calendar / Tasks): {}",
                    if ms_ready { "Ready (built-in NeoDesk OS PKCE client)" } else { "Not configured" },
                    if google_ready {
                        "Ready (configured in oauth.toml)"
                    } else {
                        "Run `neodesk accounts configure-google <client_secret.json>` or set google_client_id in /etc/neodesk/oauth.toml"
                    },
                ),
            );
            if accounts.is_empty() {
                write_line(false, "\nNo accounts linked yet. Run `neodesk accounts sign-in microsoft` or `google`.");
            } else {
                write_line(false, "\nLinked Accounts:");
                for acc in accounts {
                    let state = if !acc.last_error.is_empty() {
                        format!("error: {}", acc.last_error)
                    } else if !acc.last_sync.is_empty() {
                        format!("synced {}", acc.last_sync)
                    } else {
                        "linked".to_owned()
                    };
                    write_line(false, &format!("  - [{}] {} ({}) · {state}", acc.provider.label(), acc.label, acc.id));
                }
            }
            ExitCode::SUCCESS
        }
        "sign-in" | "login" => {
            let Some(prov_str) = args.get(1) else {
                write_line(true, "usage: neodesk accounts sign-in <google|microsoft> [--client-id ID]");
                return ExitCode::from(2);
            };
            let Some(provider) =
                Provider::parse(prov_str).filter(|p| matches!(p, Provider::Google | Provider::Microsoft))
            else {
                write_line(
                    true,
                    &format!("neodesk accounts: unsupported OAuth provider '{prov_str}' (use google or microsoft)"),
                );
                return ExitCode::from(2);
            };
            let mut client_id = String::new();
            let mut idx = 2;
            while idx < args.len() {
                if args[idx] == "--client-id"
                    && let Some(val) = args.get(idx + 1)
                {
                    client_id.clone_from(val);
                    idx += 2;
                } else {
                    idx += 1;
                }
            }
            let cfg = match oauth::OAuthConfig::for_provider(provider, &client_id, &dirs.config_home) {
                Ok(c) => c,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            write_line(false, &format!("Opening browser for {} OAuth 2.0 (PKCE) sign-in…", provider.label()));
            let bundle = match oauth::run_pkce_flow(provider, &cfg, oauth::open_default_browser) {
                Ok(b) => b,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let mut email = format!("{} Account", provider.label());
            let mut label = email.clone();
            if let Some(tok) = oauth::extract_access_token(&bundle)
                && let Ok(identity) = oauth::fetch_account_identity(provider, &tok)
            {
                email = identity.email;
                label = if identity.display_name == email {
                    email.clone()
                } else {
                    format!("{} ({})", identity.display_name, email)
                };
            }
            let mut store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let id = glib::uuid_string_random().to_string();
            if let Err(err) = SecretServiceKeyring.store(&id, provider, &email, &bundle) {
                write_line(true, &format!("neodesk accounts: {err}"));
                return ExitCode::FAILURE;
            }
            let account = Account {
                id: id.clone(),
                provider,
                label: label.clone(),
                username: email,
                endpoint: provider.default_endpoint().to_owned(),
                enabled: true,
                last_sync: String::new(),
                last_error: String::new(),
            };
            if let Err(err) = store.upsert_account(&account) {
                write_line(true, &format!("neodesk accounts: {err}"));
                return ExitCode::FAILURE;
            }
            write_line(
                false,
                &format!("Signed in to {} as {label} (tokens stored in login keyring).", provider.label()),
            );
            let outcomes = cal_sync::sync_all(&mut store, &SecretServiceKeyring);
            if let Some(o) = outcomes.into_iter().find(|o| o.account_id == id) {
                if let Some(err) = o.error {
                    write_line(true, &format!("Initial calendar sync note: {err}"));
                } else {
                    write_line(false, &format!("Synced {} events and {} reminders.", o.events, o.reminders));
                }
            }
            ExitCode::SUCCESS
        }
        "sync" => {
            let mut store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let outcomes = cal_sync::sync_all(&mut store, &SecretServiceKeyring);
            if outcomes.is_empty() {
                write_line(false, "No calendar accounts linked.");
                return ExitCode::SUCCESS;
            }
            let mut had_err = false;
            for o in outcomes {
                if let Some(err) = o.error {
                    write_line(true, &format!("{}: FAILED — {err}", o.label));
                    had_err = true;
                } else {
                    write_line(false, &format!("{}: synced {} events, {} reminders", o.label, o.events, o.reminders));
                }
            }
            if had_err { ExitCode::FAILURE } else { ExitCode::SUCCESS }
        }
        "add-event" => {
            let (Some(date), Some(title)) = (args.get(1), args.get(2)) else {
                write_line(
                    true,
                    "usage: neodesk accounts add-event <YYYY-MM-DD> <TITLE> [--provider google|microsoft] [--start HH:MM] [--end HH:MM] [--location LOC]",
                );
                return ExitCode::from(2);
            };
            let (mut start, mut end, mut location, mut provider_filter) =
                (String::new(), String::new(), String::new(), Option::<Provider>::None);
            let mut idx = 3;
            while idx < args.len() {
                match args[idx].as_str() {
                    "--start" if idx + 1 < args.len() => {
                        start.clone_from(&args[idx + 1]);
                        idx += 2;
                    }
                    "--end" if idx + 1 < args.len() => {
                        end.clone_from(&args[idx + 1]);
                        idx += 2;
                    }
                    "--location" if idx + 1 < args.len() => {
                        location.clone_from(&args[idx + 1]);
                        idx += 2;
                    }
                    "--provider" if idx + 1 < args.len() => {
                        provider_filter = match args[idx + 1].to_ascii_lowercase().as_str() {
                            "google" => Some(Provider::Google),
                            "microsoft" | "ms" | "outlook" | "azure" => Some(Provider::Microsoft),
                            other => {
                                write_line(true, &format!("neodesk accounts: unknown provider '{other}'"));
                                return ExitCode::from(2);
                            }
                        };
                        idx += 2;
                    }
                    _ => idx += 1,
                }
            }
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let accounts = store.accounts().unwrap_or_default();
            let Some(acc) = accounts.into_iter().find(|a| {
                a.enabled
                    && match provider_filter {
                        Some(want) => a.provider == want,
                        None => matches!(a.provider, Provider::Google | Provider::Microsoft),
                    }
            }) else {
                write_line(true, "neodesk accounts: no matching linked Google or Microsoft OAuth account found");
                return ExitCode::FAILURE;
            };
            let all_day = start.is_empty();
            let input = cal_sync::NewCalendarEvent {
                title: title.clone(),
                date: date.clone(),
                start_time: start,
                end_time: end,
                location,
                all_day,
            };
            match cal_sync::create_remote_event(&acc, &SecretServiceKeyring, &input) {
                Ok(ev) => {
                    let _ = store.upsert_event(&ev);
                    write_line(
                        false,
                        &format!(
                            "Created '{}' on {} ({}) [id={}]",
                            ev.title,
                            ev.start_date,
                            acc.provider.label(),
                            ev.id
                        ),
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "delete-event" => {
            let Some(event_id) = args.get(1) else {
                write_line(true, "usage: neodesk accounts delete-event <EVENT_ID> [--provider google|microsoft]");
                return ExitCode::from(2);
            };
            let mut provider_filter = Option::<Provider>::None;
            let mut idx = 2;
            while idx < args.len() {
                if args[idx] == "--provider" && idx + 1 < args.len() {
                    provider_filter = match args[idx + 1].to_ascii_lowercase().as_str() {
                        "google" => Some(Provider::Google),
                        "microsoft" | "ms" | "outlook" | "azure" => Some(Provider::Microsoft),
                        _ => None,
                    };
                    idx += 2;
                } else {
                    idx += 1;
                }
            }
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let accounts = store.accounts().unwrap_or_default();
            let linked: Vec<_> = accounts
                .into_iter()
                .filter(|a| a.enabled && matches!(a.provider, Provider::Google | Provider::Microsoft))
                .collect();
            let acc = if let Some(exact) = linked.iter().find(|a| event_id.starts_with(&format!("{}:", a.id))) {
                if let Some(want) = provider_filter
                    && exact.provider != want
                {
                    write_line(true, "neodesk accounts: event ID account does not match --provider");
                    return ExitCode::FAILURE;
                }
                exact.clone()
            } else if let Some(want) = provider_filter {
                let mut matches: Vec<_> = linked.into_iter().filter(|a| a.provider == want).collect();
                if matches.len() != 1 {
                    write_line(
                        true,
                        "neodesk accounts: expected one linked account for --provider (or pass <account_id>:<event_id>)",
                    );
                    return ExitCode::FAILURE;
                }
                matches.remove(0)
            } else if let [only] = linked.as_slice() {
                only.clone()
            } else if linked.is_empty() {
                write_line(true, "neodesk accounts: no matching linked Google or Microsoft OAuth account found");
                return ExitCode::FAILURE;
            } else {
                write_line(
                    true,
                    "neodesk accounts: multiple accounts linked; pass --provider <google|microsoft> or <account_id>:<event_id>",
                );
                return ExitCode::FAILURE;
            };
            match cal_sync::delete_remote_event(&acc, &SecretServiceKeyring, event_id) {
                Ok(()) => {
                    let _ = store.delete_event(&acc.id, event_id);
                    write_line(false, &format!("Deleted event '{}' from {}.", event_id, acc.provider.label()));
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "reminders" => {
            let include_closed = args.iter().any(|a| a == "--all");
            let json_out = args.iter().any(|a| a == "--json");
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let list = store.all_reminders(include_closed).unwrap_or_default();
            if json_out {
                let items: Vec<serde_json::Value> = list
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "id": r.id,
                            "account_id": r.account_id,
                            "provider": r.provider.key(),
                            "title": r.title,
                            "due_date": r.due_date,
                            "due_time": r.due_time,
                            "completed": r.completed,
                            "dismissed": r.dismissed,
                            "snoozed_until": r.snoozed_until,
                            "notified_at": r.notified_at,
                            "list_name": r.list_name,
                        })
                    })
                    .collect();
                write_line(false, &serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_owned()));
                return ExitCode::SUCCESS;
            }
            if list.is_empty() {
                write_line(false, "No active reminders.");
            } else {
                for r in &list {
                    let mark = if r.completed {
                        "[x]"
                    } else if r.dismissed {
                        "[-]"
                    } else {
                        "[ ]"
                    };
                    let when = match (r.due_date.is_empty(), r.due_time.is_empty()) {
                        (false, false) => format!(" · {} {}", r.due_date, r.due_time),
                        (false, true) => format!(" · {}", r.due_date),
                        _ => String::new(),
                    };
                    write_line(false, &format!("  {mark} {} ({}{when}) [id={}]", r.title, r.provider.label(), r.id));
                }
            }
            ExitCode::SUCCESS
        }
        "add-reminder" => {
            let Some(title) = args.get(1) else {
                write_line(
                    true,
                    "usage: neodesk accounts add-reminder <TITLE> [--date YYYY-MM-DD] [--time HH:MM] [--provider google|microsoft|local]",
                );
                return ExitCode::from(2);
            };
            let mut due_date = String::new();
            let mut due_time = String::new();
            let mut provider_choice: Option<Provider> = None;
            let mut idx = 2_usize;
            while idx < args.len() {
                match args[idx].as_str() {
                    "--date" if idx + 1 < args.len() => {
                        due_date.clone_from(&args[idx + 1]);
                        idx += 2;
                    }
                    "--time" if idx + 1 < args.len() => {
                        due_time.clone_from(&args[idx + 1]);
                        idx += 2;
                    }
                    "--provider" if idx + 1 < args.len() => {
                        provider_choice = match args[idx + 1].to_ascii_lowercase().as_str() {
                            "google" => Some(Provider::Google),
                            "microsoft" | "ms" | "outlook" | "azure" => Some(Provider::Microsoft),
                            "local" => Some(Provider::Local),
                            other => {
                                write_line(
                                    true,
                                    &format!(
                                        "neodesk accounts: unknown provider '{other}' (use google, microsoft, or local)"
                                    ),
                                );
                                return ExitCode::from(2);
                            }
                        };
                        idx += 2;
                    }
                    _ => idx += 1,
                }
            }
            if due_date.is_empty() && !due_time.is_empty() {
                due_date = glib::DateTime::now_local()
                    .ok()
                    .and_then(|d| d.format("%Y-%m-%d").ok())
                    .map_or_default(|s| s.to_string());
            }
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let accounts = store.accounts().unwrap_or_default();
            let cloud_acc = if provider_choice == Some(Provider::Local) {
                None
            } else {
                accounts.into_iter().find(|a| {
                    a.enabled
                        && match provider_choice {
                            Some(want) => a.provider == want,
                            None => matches!(a.provider, Provider::Google | Provider::Microsoft),
                        }
                })
            };
            let created = if let Some(acc) = cloud_acc {
                let input = cal_sync::NewReminder {
                    title: title.clone(),
                    due_date: due_date.clone(),
                    due_time: due_time.clone(),
                };
                match cal_sync::create_remote_reminder(&acc, &SecretServiceKeyring, &input) {
                    Ok(rem) => {
                        let _ = store.upsert_reminder(&rem);
                        Ok(rem)
                    }
                    Err(err) => Err(err),
                }
            } else if matches!(provider_choice, Some(Provider::Google | Provider::Microsoft)) {
                Err(neodesk_services::calendar::CalendarError::new("requested cloud provider is not linked"))
            } else {
                store.create_local_reminder(title, &due_date, &due_time)
            };
            match created {
                Ok(rem) => {
                    write_line(
                        false,
                        &format!("Created reminder '{}' ({}) [id={}]", rem.title, rem.provider.label(), rem.id),
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "complete-reminder" => {
            let Some(id) = args.get(1) else {
                write_line(true, "usage: neodesk accounts complete-reminder <ID> [--undo]");
                return ExitCode::from(2);
            };
            let completed = !args.iter().any(|a| a == "--undo");
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let Some(rem) = store.find_reminder(id).ok().flatten() else {
                write_line(true, &format!("neodesk accounts: no reminder matching '{id}'"));
                return ExitCode::FAILURE;
            };
            if let Err(err) = store.set_reminder_completed(&rem.account_id, &rem.id, completed) {
                write_line(true, &format!("neodesk accounts: {err}"));
                return ExitCode::FAILURE;
            }
            if matches!(rem.provider, Provider::Google | Provider::Microsoft)
                && let Some(acc) = store.accounts().unwrap_or_default().into_iter().find(|a| a.id == rem.account_id)
            {
                if let Err(err) = cal_sync::complete_remote_reminder(&acc, &SecretServiceKeyring, &rem, completed) {
                    write_line(true, &format!("neodesk accounts: remote update failed: {err}"));
                    return ExitCode::FAILURE;
                }
                let _ = store.clear_reminder_pending_completion(&rem.account_id, &rem.id);
            }
            let verb = if completed { "Completed" } else { "Reopened" };
            write_line(false, &format!("{verb} reminder '{}' ({}).", rem.title, rem.provider.label()));
            ExitCode::SUCCESS
        }
        "snooze-reminder" => {
            let Some(id) = args.get(1) else {
                write_line(true, "usage: neodesk accounts snooze-reminder <ID> [MINUTES]");
                return ExitCode::from(2);
            };
            let mins: i64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(15).max(1);
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let Some(rem) = store.find_reminder(id).ok().flatten() else {
                write_line(true, &format!("neodesk accounts: no reminder matching '{id}'"));
                return ExitCode::FAILURE;
            };
            let now_epoch = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
            if let Err(err) = store.snooze_reminder(&rem.account_id, &rem.id, now_epoch.saturating_add(mins * 60)) {
                write_line(true, &format!("neodesk accounts: {err}"));
                return ExitCode::FAILURE;
            }
            write_line(false, &format!("Snoozed reminder '{}' for {mins} minute(s).", rem.title));
            ExitCode::SUCCESS
        }
        "dismiss-reminder" => {
            let Some(id) = args.get(1) else {
                write_line(true, "usage: neodesk accounts dismiss-reminder <ID>");
                return ExitCode::from(2);
            };
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let Some(rem) = store.find_reminder(id).ok().flatten() else {
                write_line(true, &format!("neodesk accounts: no reminder matching '{id}'"));
                return ExitCode::FAILURE;
            };
            if let Err(err) = store.dismiss_reminder(&rem.account_id, &rem.id) {
                write_line(true, &format!("neodesk accounts: {err}"));
                return ExitCode::FAILURE;
            }
            write_line(false, &format!("Dismissed reminder '{}'.", rem.title));
            ExitCode::SUCCESS
        }
        "delete-reminder" => {
            let Some(id) = args.get(1) else {
                write_line(true, "usage: neodesk accounts delete-reminder <ID>");
                return ExitCode::from(2);
            };
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let Some(rem) = store.find_reminder(id).ok().flatten() else {
                write_line(true, &format!("neodesk accounts: no reminder matching '{id}'"));
                return ExitCode::FAILURE;
            };
            if matches!(rem.provider, Provider::Google | Provider::Microsoft)
                && let Some(acc) = store.accounts().unwrap_or_default().into_iter().find(|a| a.id == rem.account_id)
                && let Err(err) = cal_sync::delete_remote_reminder(&acc, &SecretServiceKeyring, &rem)
            {
                write_line(true, &format!("neodesk accounts: remote delete failed: {err}"));
                return ExitCode::FAILURE;
            }
            if let Err(err) = store.delete_reminder(&rem.account_id, &rem.id) {
                write_line(true, &format!("neodesk accounts: {err}"));
                return ExitCode::FAILURE;
            }
            write_line(false, &format!("Deleted reminder '{}' ({}).", rem.title, rem.provider.label()));
            ExitCode::SUCCESS
        }
        "check-reminders" => {
            let socket = match dirs.socket(ipc::WARM_SOCKET) {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            match ipc::call(&socket, &ipc::Request::new("reminders"), std::time::Duration::from_secs(5)) {
                Ok(val) => {
                    let fired = val.get("fired").and_then(serde_json::Value::as_u64).unwrap_or(0);
                    write_line(false, &format!("Checked reminders: posted {fired} due notification(s)."));
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: shell not reachable ({err})"));
                    ExitCode::FAILURE
                }
            }
        }
        "remove" => {
            let Some(target) = args.get(1) else {
                write_line(true, "usage: neodesk accounts remove <ID|EMAIL>");
                return ExitCode::from(2);
            };
            let store = match CalendarStore::open_default() {
                Ok(s) => s,
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let accounts = store.accounts().unwrap_or_default();
            let Some(acc) = accounts.into_iter().find(|a| a.id == *target || a.username.eq_ignore_ascii_case(target))
            else {
                write_line(true, &format!("neodesk accounts: no account matching '{target}'"));
                return ExitCode::FAILURE;
            };
            let _ = SecretServiceKeyring.clear(&acc.id, acc.provider);
            if let Err(err) = store.remove_account(&acc.id) {
                write_line(true, &format!("neodesk accounts: {err}"));
                ExitCode::FAILURE
            } else {
                write_line(false, &format!("Removed {} account ({}).", acc.provider.label(), acc.label));
                ExitCode::SUCCESS
            }
        }
        "configure-google" => {
            let Some(path) = args.get(1) else {
                write_line(true, "usage: neodesk accounts configure-google <client_secret.json>");
                return ExitCode::from(2);
            };
            match oauth::import_google_client_secret_json(std::path::Path::new(path), &dirs.config_home) {
                Ok(cid) => {
                    write_line(
                        false,
                        &format!(
                            "Configured Google Desktop OAuth client ({cid}) in ~/.config/neodesk/oauth.toml (0600)."
                        ),
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    write_line(true, &format!("neodesk accounts: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "open-ics" => {
            let Some(path) = args.get(1) else {
                write_line(true, "usage: neodesk accounts open-ics <file.ics>");
                return ExitCode::from(2);
            };
            neodesk_shell::ics_viewer::run_open_ics_window(path)
        }
        other => {
            write_line(
                true,
                &format!(
                    "neodesk accounts: unknown action '{other}' (try list, sign-in, sync, open-ics, add-event, delete-event, reminders, add-reminder, complete-reminder, snooze-reminder, dismiss-reminder, delete-reminder, check-reminders, remove, configure-google)"
                ),
            );
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    neodesk_shell::trace::process_started();
    neodesk_shell::memory::return_large_buffers(); // first, while this is the only thread
    neodesk_shell::memory::keep_gpu_caches(); // and while it still is
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [command, action] = args.as_slice()
        && command == "osd"
    {
        return osd_without_host(action);
    }
    if args.first().map(String::as_str) == Some("onedrive") {
        return onedrive_cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("accounts") {
        return accounts_cli(&args[1..]);
    }
    neodesk_shell::preload::gl_driver(); // beside the main thread's start-up (allocator settings are made above)
    let dirs = match paths::resolve() {
        Ok(dirs) => dirs,
        Err(err) => return fail(&err.to_string()),
    };
    // NeoDesk Shell reads theme/animations directly from config.toml; skip GTK's portal client so Dock, Wallpaper,
    // and Launcher never stall behind `xdg-desktop-portal` startup at login.
    gtk::disable_portals();
    // Single instance is enforced by the socket, not D-Bus.
    let app = gtk::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    // No resources of its own: GTK's start-up would otherwise add their path to the icon theme, which throws its
    // index away (made on a worker, `preload::icon_theme`) and makes it again on the main thread (390 ms measured).
    app.set_resource_base_path(None);
    let socket = match dirs.socket(ipc::WARM_SOCKET) {
        Ok(socket) => socket,
        Err(err) => return fail(&err.to_string()),
    };
    let listening = match Listening::at(&socket) {
        Ok(listening) => Rc::new(listening),
        Err(err) => return fail(&err.to_string()),
    };
    neodesk_shell::trace::startup("socket bound");
    if gtk::init().is_err() {
        return fail("no Wayland display: the warm host must run inside the graphical session");
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return fail("no Wayland display: the warm host must run inside the graphical session");
    };
    for signal in [nix::sys::signal::Signal::SIGTERM, nix::sys::signal::Signal::SIGINT] {
        let quitting = app.downgrade();
        glib_unix::unix_signal_add_local(signal as i32, move || {
            if let Some(app) = quitting.upgrade() {
                app.quit();
            }
            glib::ControlFlow::Break
        });
    }
    let quitting = app.downgrade();
    display.connect_closed(move |_, _| {
        if let Some(app) = quitting.upgrade() {
            app.quit();
        }
    });
    neodesk_shell::preload::icon_theme(&display); // indexed on a worker while the surfaces are made
    neodesk_shell::trace::startup("GTK started");
    let shell = match Shell::new(&dirs, &display) {
        Ok(shell) => Rc::new(shell),
        Err(_) => return fail("no display: NeoDesk surfaces need the graphical session"),
    };
    neodesk_shell::polkit::ensure_session_keyring_unlocked_async();
    let (serving, server) = (Rc::clone(&shell), Rc::clone(&listening));
    let serving_source =
        glib_unix::unix_fd_add_local(listening.listener.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
            serving.serve_one(&server.listener);
            glib::ControlFlow::Continue
        });
    neodesk_shell::trace::startup("serving");
    let held: RefCell<Option<gio::ApplicationHoldGuard>> = RefCell::default();
    app.connect_startup(|_| neodesk_shell::trace::startup("GTK's application start-up"));
    app.connect_activate(move |app| {
        neodesk_shell::trace::startup("main loop running");
        held.replace(Some(app.hold())); // resident: stay alive with no windows
    });
    let status = app.run_with_args::<&str>(&[]);
    serving_source.remove(); // the socket goes with the last reference to it, which this watch held
    drop(listening);
    if status == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
