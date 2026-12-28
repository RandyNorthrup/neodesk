// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native frosted-glass GTK 4 `.ics` Calendar Invitation viewer (`neodesk accounts open-ics <file>`).
//!
//! Opens iCalendar (`.ics`) invitations and event files, displays every event's title, date, time, and location,
//! and lets the user add them with one click into their Local Calendar or any connected Google/Microsoft account.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};
use neodesk_core::theme::render::neodesk_css::{self, APP_CHROME_CLASS};
use neodesk_core::theme::{model as theme_model, recolour};
use neodesk_core::{config, paths};
use neodesk_services::calendar::parsers::parse_ics;
use neodesk_services::calendar::sync::{self as cal_sync, NewCalendarEvent};
use neodesk_services::calendar::{
    Account, CalendarError, CalendarEvent, CalendarStore, LOCAL_ACCOUNT_ID, Provider, Reminder, SecretServiceKeyring,
};

const ICS_APP_ID: &str = "org.neodesk.Calendar";
const DEFAULT_WIDTH: i32 = 500;
const DEFAULT_HEIGHT: i32 = 420;

const CSS: &str = r"
window.ics-viewer { background: #140c0f; color: #f0d4cf; }
.ics-root { padding: 18px 20px 18px 20px; }
.ics-card {
  background: rgba(34, 20, 25, 0.88);
  border: 1px solid rgba(183, 110, 121, 0.30);
  border-radius: 14px;
  padding: 14px 16px;
}
.ics-title { font-size: 15pt; font-weight: 700; color: #f8ebe8; }
.ics-meta { font-size: 10pt; color: rgba(224, 191, 184, 0.84); }
.ics-dim { font-size: 9.5pt; color: rgba(224, 191, 184, 0.62); }
.ics-status { font-size: 9.5pt; font-weight: 600; color: #b7d9b0; }
.ics-error { font-size: 9.5pt; font-weight: 600; color: #e8737c; }
button.ics-primary {
  background: #b76e79;
  color: #1a0f12;
  font-weight: 700;
  border-radius: 9px;
  padding: 7px 16px;
  border: 1px solid #b76e79;
}
button.ics-primary:hover { background: #c98591; color: #1a0f12; }
button.ics-secondary {
  background: rgba(255, 255, 255, 0.06);
  color: #f0d4cf;
  border-radius: 9px;
  padding: 7px 14px;
  border: 1px solid rgba(224, 191, 184, 0.22);
}
button.ics-secondary:hover { background: rgba(224, 191, 184, 0.14); }
";

/// Parsed contents of an `.ics` file ready for preview and import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedIcsFile {
    /// Display filename of the invitation.
    pub filename: String,
    /// Calendar events (`VEVENT`) parsed from the file.
    pub events: Vec<CalendarEvent>,
    /// Reminders (`VTODO`) parsed from the file.
    pub reminders: Vec<Reminder>,
}

/// Resolve a CLI argument (local path or `file://` URI) to a filesystem path.
#[must_use]
pub fn resolve_ics_path(arg: &str) -> PathBuf {
    if arg.starts_with("file://")
        && let Some(path) = gio::File::for_uri(arg).path()
    {
        return path;
    }
    PathBuf::from(arg)
}

/// Read and parse an `.ics` file from disk into events and reminders.
///
/// # Errors
/// Returns an error if the file cannot be read or contains no events or reminders.
pub fn load_ics_file(path: &Path) -> Result<ParsedIcsFile, String> {
    let raw = std::fs::read_to_string(path).map_err(|err| format!("Could not read {}: {err}", path.display()))?;
    let (events, reminders) = parse_ics(&raw, LOCAL_ACCOUNT_ID, Provider::Local);
    if events.is_empty() && reminders.is_empty() {
        return Err("This calendar file does not contain any events or reminders.".to_owned());
    }
    let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("Calendar Invitation").to_owned();
    Ok(ParsedIcsFile { filename, events, reminders })
}

/// Format an event's date and time window in 12-hour or 24-hour style.
#[must_use]
pub fn format_event_schedule(ev: &CalendarEvent, clock_24h: bool) -> String {
    let date_pretty = format_iso_date(&ev.start_date);
    if ev.all_day || ev.start_time.is_empty() {
        return format!("{date_pretty}  ·  All day");
    }
    let start = format_hhmm(&ev.start_time, clock_24h);
    if ev.end_time.is_empty() || ev.end_time == ev.start_time {
        format!("{date_pretty}  ·  {start}")
    } else {
        let end = format_hhmm(&ev.end_time, clock_24h);
        format!("{date_pretty}  ·  {start} – {end}")
    }
}

fn format_iso_date(date: &str) -> String {
    let mut parts = date.split('-');
    let (Some(y), Some(m), Some(d)) = (
        parts.next().and_then(|s| s.parse::<i32>().ok()),
        parts.next().and_then(|s| s.parse::<i32>().ok()),
        parts.next().and_then(|s| s.parse::<i32>().ok()),
    ) else {
        return date.to_owned();
    };
    let tz = glib::TimeZone::local();
    glib::DateTime::new(&tz, y, m, d, 12, 0, 0.0)
        .ok()
        .and_then(|dt| dt.format("%A, %B %-d, %Y").ok())
        .map_or_else(|| date.to_owned(), |s| s.to_string())
}

fn format_hhmm(hhmm: &str, clock_24h: bool) -> String {
    let mut parts = hhmm.split(':');
    let (Some(h), Some(m)) =
        (parts.next().and_then(|s| s.parse::<u32>().ok()), parts.next().and_then(|s| s.parse::<u32>().ok()))
    else {
        return hhmm.to_owned();
    };
    if clock_24h {
        return format!("{h:02}:{m:02}");
    }
    let suffix = if h >= 12 { "PM" } else { "AM" };
    let h12 = match h % 12 {
        0 => 12,
        other => other,
    };
    format!("{h12}:{m:02} {suffix}")
}

fn desktop_uses_24h() -> bool {
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return false;
    };
    if source.lookup("org.gnome.desktop.interface", true).is_none() {
        return false;
    }
    let settings = gio::Settings::new("org.gnome.desktop.interface");
    settings.string("clock-format") == "24h"
}

fn install_style(display: &gdk::Display) {
    let theme_name = paths::resolve()
        .ok()
        .and_then(|dirs| config::load(&dirs.config_file()).ok())
        .map_or_else(|| config::Config::default().appearance.theme, |c| c.appearance.theme);
    let theme = theme_model::builtin(&theme_name).or_else(|_| theme_model::builtin("slate")).ok();
    let scheme = if theme.as_ref().is_some_and(|t| t.bg.luminance() > 0.4) {
        gtk::InterfaceColorScheme::Light
    } else {
        gtk::InterfaceColorScheme::Dark
    };
    gtk::Settings::for_display(display).set_gtk_interface_color_scheme(scheme);
    if let Some(theme) = theme.as_ref() {
        let chrome = gtk::CssProvider::new();
        chrome.load_from_string(&neodesk_css::render_app_chrome(theme));
        gtk::style_context_add_provider_for_display(display, &chrome, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let styled = theme.as_ref().and_then(|t| recolour::recolour(CSS, t).ok()).unwrap_or_else(|| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&styled);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

fn import_into_calendar(parsed: &ParsedIcsFile, target_account: Option<&Account>) -> Result<String, CalendarError> {
    let store = CalendarStore::open_default()?;
    let mut imported_events = 0_usize;
    let mut imported_reminders = 0_usize;

    for ev in &parsed.events {
        if let Some(acc) = target_account
            && matches!(acc.provider, Provider::Google | Provider::Microsoft)
        {
            let input = NewCalendarEvent {
                title: ev.title.clone(),
                date: ev.start_date.clone(),
                start_time: ev.start_time.clone(),
                end_time: ev.end_time.clone(),
                location: ev.location.clone(),
                all_day: ev.all_day,
            };
            let created = cal_sync::create_remote_event(acc, &SecretServiceKeyring, &input)?;
            store.upsert_event(&created)?;
        } else {
            let mut local = ev.clone();
            LOCAL_ACCOUNT_ID.clone_into(&mut local.account_id);
            local.provider = Provider::Local;
            if local.id.is_empty() {
                local.id = format!("ics-{}", glib::uuid_string_random());
            }
            store.upsert_event(&local)?;
        }
        imported_events += 1;
    }

    for rem in &parsed.reminders {
        let mut local = rem.clone();
        LOCAL_ACCOUNT_ID.clone_into(&mut local.account_id);
        local.provider = Provider::Local;
        if local.id.is_empty() {
            local.id = format!("ics-rem-{}", glib::uuid_string_random());
        }
        store.upsert_reminder(&local)?;
        imported_reminders += 1;
    }

    let dest = target_account.map_or("Local Calendar", |a| a.label.as_str());
    match (imported_events, imported_reminders) {
        (1, 0) => Ok(format!("Added event to {dest}.")),
        (n, 0) => Ok(format!("Added {n} events to {dest}.")),
        (0, 1) => Ok("Added reminder to Local Calendar.".to_owned()),
        (0, m) => Ok(format!("Added {m} reminders to Local Calendar.")),
        (n, m) => Ok(format!("Added {n} event(s) and {m} reminder(s) to {dest}.")),
    }
}

/// Launch the native GTK 4 `.ics` Calendar Invitation window for `raw_arg`.
#[must_use]
#[allow(clippy::too_many_lines)] // builds declarative GTK invitation dialog with destination selector and import handler
pub fn run_open_ics_window(raw_arg: &str) -> ExitCode {
    let path = resolve_ics_path(raw_arg);
    let parsed_result = load_ics_file(&path);
    let app = gtk::Application::new(Some(ICS_APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    let result_slot = Rc::new(RefCell::new(Some(parsed_result)));

    app.connect_activate(move |app| {
        if let Some(display) = gdk::Display::default() {
            install_style(&display);
        }
        let clock_24h = desktop_uses_24h();
        let parsed_res =
            result_slot.borrow_mut().take().unwrap_or_else(|| Err("No calendar file provided.".to_owned()));

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Calendar Invitation")
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .css_classes([APP_CHROME_CLASS, "ics-viewer"])
            .build();

        let header = gtk::HeaderBar::new();
        let h_title = gtk::Label::builder()
            .label("Calendar Invitation")
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["title"])
            .build();
        header.set_title_widget(Some(&h_title));
        window.set_titlebar(Some(&header));

        let root =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).css_classes(["ics-root"]).build();

        let keys = gtk::EventControllerKey::new();
        let w_esc = window.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                w_esc.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        window.add_controller(keys);

        match parsed_res {
            Err(err) => {
                let card = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(8)
                    .css_classes(["ics-card"])
                    .build();
                let heading = gtk::Label::builder()
                    .label("Could not open calendar file")
                    .halign(gtk::Align::Start)
                    .css_classes(["ics-title"])
                    .build();
                let detail = gtk::Label::builder()
                    .label(&err)
                    .halign(gtk::Align::Start)
                    .wrap(true)
                    .css_classes(["ics-meta"])
                    .build();
                card.append(&heading);
                card.append(&detail);
                root.append(&card);

                let actions =
                    gtk::Box::builder().orientation(gtk::Orientation::Horizontal).halign(gtk::Align::End).build();
                let close_btn = gtk::Button::builder().label("Close").css_classes(["ics-secondary"]).build();
                let w_close = window.clone();
                close_btn.connect_clicked(move |_| w_close.close());
                actions.append(&close_btn);
                root.append(&actions);
            }
            Ok(parsed) => {
                let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
                for ev in &parsed.events {
                    let card = gtk::Box::builder()
                        .orientation(gtk::Orientation::Vertical)
                        .spacing(6)
                        .css_classes(["ics-card"])
                        .build();
                    let title = gtk::Label::builder()
                        .label(&ev.title)
                        .halign(gtk::Align::Start)
                        .xalign(0.0)
                        .wrap(true)
                        .css_classes(["ics-title"])
                        .build();
                    let sched = gtk::Label::builder()
                        .label(format_event_schedule(ev, clock_24h))
                        .halign(gtk::Align::Start)
                        .xalign(0.0)
                        .wrap(true)
                        .css_classes(["ics-meta"])
                        .build();
                    card.append(&title);
                    card.append(&sched);
                    if !ev.location.is_empty() {
                        let loc = gtk::Label::builder()
                            .label(format!("Location: {}", ev.location))
                            .halign(gtk::Align::Start)
                            .xalign(0.0)
                            .wrap(true)
                            .css_classes(["ics-dim"])
                            .build();
                        card.append(&loc);
                    }
                    list.append(&card);
                }
                for rem in &parsed.reminders {
                    let card = gtk::Box::builder()
                        .orientation(gtk::Orientation::Vertical)
                        .spacing(6)
                        .css_classes(["ics-card"])
                        .build();
                    let title = gtk::Label::builder()
                        .label(&rem.title)
                        .halign(gtk::Align::Start)
                        .xalign(0.0)
                        .wrap(true)
                        .css_classes(["ics-title"])
                        .build();
                    let due = if rem.due_date.is_empty() {
                        "Reminder".to_owned()
                    } else {
                        format!("Reminder  ·  Due {}", format_iso_date(&rem.due_date))
                    };
                    let meta = gtk::Label::builder()
                        .label(&due)
                        .halign(gtk::Align::Start)
                        .xalign(0.0)
                        .css_classes(["ics-meta"])
                        .build();
                    card.append(&title);
                    card.append(&meta);
                    list.append(&card);
                }

                let scroll = gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .vscrollbar_policy(gtk::PolicyType::Automatic)
                    .vexpand(true)
                    .child(&list)
                    .build();
                root.append(&scroll);

                // Destination calendar selector (Local Calendar + any linked Google/Microsoft accounts).
                let cloud_accounts: Vec<Account> = CalendarStore::open_default()
                    .and_then(|s| s.accounts())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|a| a.enabled && matches!(a.provider, Provider::Google | Provider::Microsoft))
                    .collect();
                let mut target_labels = vec!["Local Calendar".to_owned()];
                for acc in &cloud_accounts {
                    target_labels.push(format!("{} ({})", acc.label, acc.provider.label()));
                }
                let label_refs: Vec<&str> = target_labels.iter().map(String::as_str).collect();
                let target_drop = gtk::DropDown::new(Some(gtk::StringList::new(&label_refs)), gtk::Expression::NONE);
                target_drop.update_property(&[gtk::accessible::Property::Label("Destination calendar")]);

                let dest_row = gtk::Box::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .spacing(10)
                    .valign(gtk::Align::Center)
                    .build();
                let dest_lbl =
                    gtk::Label::builder().label("Add to").halign(gtk::Align::Start).css_classes(["ics-meta"]).build();
                target_drop.set_hexpand(true);
                dest_row.append(&dest_lbl);
                dest_row.append(&target_drop);
                root.append(&dest_row);

                let status =
                    gtk::Label::builder().halign(gtk::Align::Start).xalign(0.0).wrap(true).visible(false).build();
                root.append(&status);

                let actions = gtk::Box::builder()
                    .orientation(gtk::Orientation::Horizontal)
                    .spacing(10)
                    .halign(gtk::Align::End)
                    .build();
                let close_btn = gtk::Button::builder().label("Close").css_classes(["ics-secondary"]).build();
                let add_label = if parsed.events.len() + parsed.reminders.len() > 1 {
                    "Add All to Calendar"
                } else {
                    "Add to Calendar"
                };
                let add_btn = gtk::Button::builder().label(add_label).css_classes(["ics-primary"]).build();
                actions.append(&close_btn);
                actions.append(&add_btn);
                root.append(&actions);

                let w_close = window.clone();
                close_btn.connect_clicked(move |_| w_close.close());

                let parsed_rc = Rc::new(parsed);
                let accounts_rc = Rc::new(cloud_accounts);
                let status_ref = status.clone();
                let add_ref = add_btn.clone();
                let drop_ref = target_drop.clone();
                add_btn.connect_clicked(move |_| {
                    let idx = usize::try_from(drop_ref.selected()).unwrap_or(0);
                    let target = idx.checked_sub(1).and_then(|i| accounts_rc.get(i));
                    match import_into_calendar(&parsed_rc, target) {
                        Ok(msg) => {
                            status_ref.remove_css_class("ics-error");
                            status_ref.add_css_class("ics-status");
                            status_ref.set_label(&msg);
                            status_ref.set_visible(true);
                            add_ref.set_label("Added");
                            add_ref.set_sensitive(false);
                        }
                        Err(err) => {
                            status_ref.remove_css_class("ics-status");
                            status_ref.add_css_class("ics-error");
                            status_ref.set_label(&err.to_string());
                            status_ref.set_visible(true);
                        }
                    }
                });
            }
        }

        window.set_child(Some(&root));
        window.present();
    });

    let code = app.run_with_args::<&str>(&[]);
    if code == glib::ExitCode::SUCCESS { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_valid_ics_event_and_formats_12h_and_24h_schedules() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("invite.ics");
        std::fs::write(
            &path,
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test-1@example.com\r\nSUMMARY:Design Review\r\nDTSTART:20261229T143000Z\r\nDTEND:20261229T151500Z\r\nLOCATION:Conference Room B\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        )
        .expect("write");

        let parsed = load_ics_file(&path).expect("parse ics");
        assert_eq!(parsed.filename, "invite.ics");
        assert_eq!(parsed.events.len(), 1);
        assert_eq!(parsed.events[0].title, "Design Review");
        assert_eq!(parsed.events[0].location, "Conference Room B");

        let s12 = format_event_schedule(&parsed.events[0], false);
        assert!(s12.contains("2:30 PM – 3:15 PM"), "12h schedule: {s12}");
        let s24 = format_event_schedule(&parsed.events[0], true);
        assert!(s24.contains("14:30 – 15:15"), "24h schedule: {s24}");
    }

    #[test]
    fn rejects_empty_ics_file_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("empty.ics");
        std::fs::write(&path, "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n").expect("write");
        assert!(load_ics_file(&path).is_err());
    }

    #[test]
    fn resolves_file_uri_and_plain_path() {
        assert_eq!(resolve_ics_path("file:///tmp/meeting%20invite.ics"), PathBuf::from("/tmp/meeting invite.ics"));
        assert_eq!(resolve_ics_path("/tmp/plain.ics"), PathBuf::from("/tmp/plain.ics"));
    }
}
