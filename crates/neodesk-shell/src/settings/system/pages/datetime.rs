// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Date & time page: time zone, automatic time, 12/24-hour clock; time servers, manual time, formats
//! (`neodesk.settings.pages.datetime_page`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::pyrepr;
use neodesk_services::calendar::{
    Account, CalendarStore, Keyring, Provider, SecretServiceKeyring, oauth, sync as cal_sync,
};

use crate::settings::controls::build::{NOTHING_HERE, action, choice, rows, text, toggle};
use crate::settings::controls::{
    Options, PageSpec, Res, Row, RowAction, Section, SettingError, always, get, options, set,
};
use crate::settings::system::backends::datetime::{self as dtb, DateTimeBackend, LocaleFacts, Wall};
use crate::settings::system::backends::localtime::Zone;

const MANUAL_EXAMPLE: &str = "2026-12-31 21:30";

/// What Python's `strptime` matches for `%Y-%m-%d %H:%M` (its own patterns for `%Y`, `%m`, `%d`, `%H`, `%M`; the
/// space matches any run of white space). Matched from the start; the whole text must be used.
#[allow(clippy::unwrap_used)] // a literal pattern, checked by the tests
static MANUAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?P<Y>[0-9][0-9][0-9][0-9])-(?P<m>1[0-2]|0[1-9]|[1-9])-(?P<d>3[01]|[12][0-9]|0[1-9]|[1-9]| [1-9])[\s\x1c-\x1f]+(?P<H>2[0-3]|[0-1][0-9]|[0-9]):(?P<M>[0-5][0-9]|[0-9])",
    )
    .unwrap()
});

/// The wall-clock time typed as `YYYY-MM-DD HH:MM`, as `datetime.strptime` reads it (None: not a date and time).
#[must_use]
pub fn parse_wall(text: &str) -> Option<Wall> {
    let text = pyrepr::strip(text);
    let found = MANUAL.captures(text).ok().flatten()?;
    if found.get(0)?.end() != text.len() {
        return None; // "unconverted data remains"
    }
    let number = |name: &str| found.name(name).and_then(|m| pyrepr::strip(m.as_str()).parse::<i32>().ok());
    let (year, month, day) = (number("Y")?, number("m")?, number("d")?);
    if year < 1 || day > dtb::days_in_month(year, month) {
        return None;
    }
    Some((year, month, day, number("H")?, number("M")?, 0))
}

/// The instant `text` (local time in `zone`) names, in seconds since 1970, as the page sends it.
///
/// # Errors
/// Not a date and time like 2026-12-31 21:30 (or one Python could not place in time).
pub fn parse(text: &str, zone: &Zone) -> Res<i64> {
    parse_wall(text)
        .and_then(|wall| dtb::local_seconds(wall, zone))
        .ok_or_else(|| SettingError(format!("type the date and time as {MANUAL_EXAMPLE}")))
}

/// Installed locales.
pub type Locales = Rc<dyn Fn() -> Vec<String>>;

/// Provider options for linked calendar & reminders accounts.
pub const PROVIDER_OPTIONS: [(&str, &str); 3] = [
    ("apple", "Apple iCloud (CalDAV)"),
    ("google", "Google Calendar & Tasks"),
    ("microsoft", "Microsoft Outlook & To Do"),
];

/// Calendar & reminders account backend (real implementation uses SQLite cache + `libsecret` keyring).
pub trait CalendarAccounts {
    /// Linked accounts.
    ///
    /// # Errors
    /// The account store could not be read.
    fn accounts(&self) -> Res<Vec<Account>>;
    /// Link a new account, storing `secret` strictly in the login keyring.
    ///
    /// # Errors
    /// Validation, keyring storage, or database write failed.
    fn link(&self, provider: Provider, email: &str, endpoint: &str, secret: &str) -> Res<String>;
    /// Remove a linked account and clear its credential from the login keyring.
    ///
    /// # Errors
    /// Keyring or database removal failed.
    fn remove(&self, account_id: &str, provider: Provider) -> Res<String>;
    /// Sync one account (or all enabled accounts when `account_id` is `None`).
    ///
    /// # Errors
    /// Store or sync failed.
    fn sync(&self, account_id: Option<&str>) -> Res<String>;
    /// Link a Google or Microsoft account via interactive browser loopback PKCE OAuth 2.0.
    ///
    /// # Errors
    /// OAuth flow, keyring storage, or database write failed.
    fn link_oauth(&self, _provider: Provider, _email: &str, _endpoint: &str, _client_id: &str) -> Res<String> {
        Err(SettingError::new("browser OAuth sign-in is not configured"))
    }
}

struct EmptyCalendar;

impl CalendarAccounts for EmptyCalendar {
    fn accounts(&self) -> Res<Vec<Account>> {
        Ok(Vec::new())
    }
    fn link(&self, _provider: Provider, _email: &str, _endpoint: &str, _secret: &str) -> Res<String> {
        Err(SettingError::new("calendar sync is not configured"))
    }
    fn remove(&self, _account_id: &str, _provider: Provider) -> Res<String> {
        Err(SettingError::new("calendar sync is not configured"))
    }
    fn sync(&self, _account_id: Option<&str>) -> Res<String> {
        Ok("No calendar accounts linked".to_owned())
    }
}

/// Production calendar account backend backed by `calendar.db` and `libsecret`.
pub struct RealCalendarAccounts {
    db_path: PathBuf,
    keyring: Box<dyn Keyring>,
}

impl RealCalendarAccounts {
    /// Create a backend using `db_path` and the system Secret Service login keyring.
    #[must_use]
    pub fn new(db_path: PathBuf) -> Self {
        Self::with_keyring(db_path, Box::new(SecretServiceKeyring))
    }

    /// Create a backend using `db_path` and a custom keyring (for testing).
    #[must_use]
    pub fn with_keyring(db_path: PathBuf, keyring: Box<dyn Keyring>) -> Self {
        Self { db_path, keyring }
    }

    fn store(&self) -> Res<CalendarStore> {
        CalendarStore::open(&self.db_path).map_err(|err| SettingError(err.0))
    }
}

impl CalendarAccounts for RealCalendarAccounts {
    fn accounts(&self) -> Res<Vec<Account>> {
        self.store()?.accounts().map_err(|err| SettingError(err.0))
    }

    fn link(&self, provider: Provider, email: &str, endpoint: &str, secret: &str) -> Res<String> {
        let email = pyrepr::strip(email);
        if email.is_empty() {
            return Err(SettingError::new("enter the account email first"));
        }
        let secret = secret.trim();
        if secret.is_empty() {
            return Err(SettingError::new("enter an app-specific password or OAuth token"));
        }
        let raw_endpoint = pyrepr::strip(endpoint);
        let endpoint = if raw_endpoint.is_empty() {
            provider.default_endpoint().to_owned()
        } else {
            cal_sync::validate_endpoint(raw_endpoint).map_err(|err| SettingError(err.0))?
        };
        let id = glib::uuid_string_random().to_string();
        self.keyring.store(&id, provider, email, secret).map_err(|err| SettingError(err.0))?;
        let account = Account {
            id: id.clone(),
            provider,
            label: email.to_owned(),
            username: email.to_owned(),
            endpoint,
            enabled: true,
            last_sync: String::new(),
            last_error: String::new(),
        };
        self.store()?.upsert_account(&account).map_err(|err| SettingError(err.0))?;
        Ok(format!("Linked {} ({email}); credentials saved in login keyring", provider.label()))
    }

    fn remove(&self, account_id: &str, provider: Provider) -> Res<String> {
        let _ = self.keyring.clear(account_id, provider);
        self.store()?.remove_account(account_id).map_err(|err| SettingError(err.0))?;
        Ok("Account removed".to_owned())
    }

    fn sync(&self, account_id: Option<&str>) -> Res<String> {
        let mut store = self.store()?;
        let outcomes = cal_sync::sync_all(&mut store, self.keyring.as_ref());
        let matching: Vec<_> = match account_id {
            Some(id) => outcomes.into_iter().filter(|o| o.account_id == id).collect(),
            None => outcomes,
        };
        if matching.is_empty() {
            return Ok("No calendar accounts linked".to_owned());
        }
        let errors: Vec<String> =
            matching.iter().filter_map(|o| o.error.as_ref().map(|e| format!("{}: {e}", o.label))).collect();
        let events: usize = matching.iter().map(|o| o.events).sum();
        let reminders: usize = matching.iter().map(|o| o.reminders).sum();
        if !errors.is_empty() {
            return Err(SettingError(errors.join("; ")));
        }
        Ok(format!("Synced {events} events and {reminders} reminders"))
    }

    fn link_oauth(&self, provider: Provider, email: &str, endpoint: &str, client_id: &str) -> Res<String> {
        let config_home = neodesk_core::paths::resolve().map_err(|err| SettingError(err.to_string()))?.config_home;
        let cfg =
            oauth::OAuthConfig::for_provider(provider, client_id, &config_home).map_err(|err| SettingError(err.0))?;
        let bundle =
            oauth::run_pkce_flow(provider, &cfg, oauth::open_default_browser).map_err(|err| SettingError(err.0))?;
        let mut resolved_email = pyrepr::strip(email).to_owned();
        if resolved_email.is_empty()
            && let Some(tok) = oauth::extract_access_token(&bundle)
            && let Ok(identity) = oauth::fetch_account_identity(provider, &tok)
        {
            resolved_email = identity.email;
        }
        if resolved_email.is_empty() {
            resolved_email = format!("{} Account", provider.label());
        }
        self.link(provider, &resolved_email, endpoint, &bundle)
    }
}

/// The page's settings and their backend.
pub struct DateTimePage {
    dt: Rc<dyn DateTimeBackend>,
    locales: Locales,
    facts: LocaleFacts,
    calendar: Rc<dyn CalendarAccounts>,
    link_provider: RefCell<String>,
    link_email: RefCell<String>,
    link_endpoint: RefCell<String>,
}

impl DateTimePage {
    /// Bind the page; `locales` and `facts` list the installed locales and describe one.
    #[must_use]
    pub fn new(backend: Rc<dyn DateTimeBackend>, locales: Locales, facts: LocaleFacts) -> Rc<Self> {
        Self::with_calendar(backend, locales, facts, Rc::new(EmptyCalendar))
    }

    /// Bind the page with a calendar & reminders sync backend.
    #[must_use]
    pub fn with_calendar(
        backend: Rc<dyn DateTimeBackend>,
        locales: Locales,
        facts: LocaleFacts,
        calendar: Rc<dyn CalendarAccounts>,
    ) -> Rc<Self> {
        Rc::new(Self {
            dt: backend,
            locales,
            facts,
            calendar,
            link_provider: RefCell::new("apple".to_owned()),
            link_email: RefCell::new(String::new()),
            link_endpoint: RefCell::new(String::new()),
        })
    }

    /// Rows listing linked Apple/Google/Microsoft calendar accounts.
    ///
    /// # Errors
    /// The account store could not be read.
    pub fn account_rows(&self) -> Res<Vec<Row>> {
        let mut found = Vec::new();
        for acc in self.calendar.accounts()? {
            let status = if !acc.last_error.is_empty() {
                format!("{} · Error: {}", acc.provider.label(), acc.last_error)
            } else if !acc.last_sync.is_empty() {
                format!("{} · Synced", acc.provider.label())
            } else {
                format!("{} · Linked", acc.provider.label())
            };
            let (cal_sync, id_sync) = (Rc::clone(&self.calendar), acc.id.clone());
            let sync_act = RowAction::new("Sync", move || cal_sync.sync(Some(&id_sync)));
            let (cal_rm, id_rm, provider) = (Rc::clone(&self.calendar), acc.id.clone(), acc.provider);
            let remove_act = RowAction::new("Remove", move || cal_rm.remove(&id_rm, provider)).destructive();
            found.push(Row::new(&acc.label, &status, vec![sync_act, remove_act], "x-office-calendar-symbolic"));
        }
        Ok(found)
    }

    /// Row that links the entered account with a secret password/token stored in the login keyring.
    #[must_use]
    pub fn link_rows(self: &Rc<Self>) -> Vec<Row> {
        let page = Rc::clone(self);
        let provider = Provider::parse(&self.link_provider.borrow()).unwrap_or(Provider::Apple);
        let email = self.link_email.borrow().clone();
        let title = if email.is_empty() {
            format!("Link {} account", provider.label())
        } else {
            format!("Link {} ({email})", provider.label())
        };
        let connect = RowAction::with_text("Link", provider.credential_hint(), move |secret| {
            let provider = Provider::parse(&page.link_provider.borrow()).unwrap_or(Provider::Apple);
            let email = page.link_email.borrow().clone();
            let endpoint = page.link_endpoint.borrow().clone();
            let msg = page.calendar.link(provider, &email, &endpoint, &secret)?;
            page.link_email.borrow_mut().clear();
            page.link_endpoint.borrow_mut().clear();
            Ok(msg)
        })
        .secret();
        let mut actions = vec![connect];
        if matches!(provider, Provider::Google | Provider::Microsoft) {
            let oauth_page = Rc::clone(self);
            let browser_login = RowAction::with_text(
                "Sign in (OAuth)",
                "OAuth Client ID (blank uses ~/.config/neodesk/oauth.toml)",
                move |client_id| {
                    let provider = Provider::parse(&oauth_page.link_provider.borrow()).unwrap_or(Provider::Google);
                    let email = oauth_page.link_email.borrow().clone();
                    let endpoint = oauth_page.link_endpoint.borrow().clone();
                    let msg = oauth_page.calendar.link_oauth(provider, &email, &endpoint, &client_id)?;
                    oauth_page.link_email.borrow_mut().clear();
                    oauth_page.link_endpoint.borrow_mut().clear();
                    Ok(msg)
                },
            );
            actions.insert(0, browser_login);
        }
        vec![Row::new(&title, "Credentials are saved in the login keyring", actions, "")]
    }

    /// The current local time, as typed into the manual field.
    #[must_use]
    pub fn now_text() -> String {
        glib::DateTime::now_local().and_then(|now| now.format("%Y-%m-%d %H:%M")).map_or_default(|text| text.to_string())
    }

    /// Set the clock from `YYYY-MM-DD HH:MM` (local time).
    ///
    /// # Errors
    /// Not a date and time, or the backend refused.
    pub fn set_manual(&self, text: &str) -> Res<()> {
        self.dt.set_time(parse(text, &Zone::local())?)
    }

    /// Installed locales with an example date and the first day of their week.
    #[must_use]
    pub fn locale_options(&self) -> Options {
        let mut found: Options = Vec::new();
        for name in (self.locales)() {
            if let Some((sample, first)) = (self.facts)(&name) {
                let label = format!("{sample} · weeks start on {first} ({name})");
                found.push((name, label));
            }
        }
        let current = self.dt.time_locale();
        if !found.iter().any(|(value, _)| *value == current) {
            found.insert(0, (current.clone(), format!("{current} (not installed)")));
        }
        found
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let d = |page: &Rc<Self>| Rc::clone(&page.dt);
        let (z1, z2, z3, a1, a2, c1, c2) = (d(self), d(self), d(self), d(self), d(self), d(self), d(self));
        let (acc_rows, p_get, p_set, e_get, e_set, u_get, u_set, link_row, sync_all) = (
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
        );
        vec![
            Section::new(
                "Date and time",
                vec![
                    choice(
                        "Time zone",
                        get(move || {
                            Ok(z1.timezones()?.into_iter().map(|z| (z.clone(), z.replace('_', " "))).collect())
                        }),
                        get(move || z2.timezone()),
                        set(move |zone: String| z3.set_timezone(&zone)),
                        "Changing it may ask for the administrator password",
                    ),
                    toggle(
                        "Set the time automatically",
                        get(move || a1.automatic()),
                        set(move |on: bool| a2.set_automatic(on)),
                        "From time servers on the internet",
                    ),
                    choice(
                        "Clock",
                        always(|| options(&[("24h", "24-hour (21:30)"), ("12h", "12-hour (9:30 PM)")])),
                        get(move || c1.clock_format()),
                        set(move |value: String| c2.set_clock_format(&value)),
                        "In apps that follow the desktop setting",
                    ),
                ],
            ),
            Section::new(
                "Calendar & reminders",
                vec![
                    rows(
                        "Linked accounts",
                        get(move || acc_rows.account_rows()),
                        "No calendar accounts linked",
                        "Synced events and reminders appear in the Clock & Calendar flyout",
                    ),
                    choice(
                        "Account provider",
                        always(|| options(&PROVIDER_OPTIONS)),
                        get(move || Ok(p_get.link_provider.borrow().clone())),
                        set(move |value: String| {
                            p_set.link_provider.replace(value);
                            Ok(())
                        }),
                        "",
                    ),
                    text(
                        "Account email",
                        get(move || Ok(e_get.link_email.borrow().clone())),
                        set(move |value: String| {
                            e_set.link_email.replace(pyrepr::strip(&value).to_owned());
                            Ok(())
                        }),
                        "you@example.com",
                        "Apple ID, Google, or Microsoft account email",
                    ),
                    text(
                        "CalDAV or API URL",
                        get(move || Ok(u_get.link_endpoint.borrow().clone())),
                        set(move |value: String| {
                            u_set.link_endpoint.replace(pyrepr::strip(&value).to_owned());
                            Ok(())
                        }),
                        "Leave empty for provider default",
                        "Optional custom HTTPS endpoint (e.g. specific iCloud calendar URL)",
                    ),
                    rows("Connect account", get(move || Ok(link_row.link_rows())), NOTHING_HERE, ""),
                    action(
                        "Sync calendars now",
                        get(move || sync_all.calendar.sync(None).map(Some)),
                        "Fetch upcoming events and reminders from all linked accounts",
                        false,
                    ),
                ],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let d = |page: &Rc<Self>| Rc::clone(&page.dt);
        let (t1, t2, l1, l2) = (d(self), d(self), d(self), d(self));
        let (manual, listing) = (Rc::clone(self), Rc::clone(self));
        vec![
            Section::new(
                "Time",
                vec![
                    text(
                        "Time servers",
                        always(move || t1.time_servers()),
                        set(move |servers: String| t2.set_time_servers(&servers)),
                        "0.pool.ntp.org 1.pool.ntp.org",
                        "Separated by spaces; empty uses your distribution's servers",
                    ),
                    text(
                        "Date and time",
                        always(Self::now_text),
                        set(move |value: String| manual.set_manual(&value)),
                        MANUAL_EXAMPLE,
                        "Only when automatic time is off",
                    ),
                ],
            ),
            Section::new(
                "Formats",
                vec![choice(
                    "Date format and first day of the week",
                    always(move || listing.locale_options()),
                    always(move || l1.time_locale()),
                    set(move |name: String| l2.set_time_locale(&name)),
                    "For programs started from now on; generate more with locale-gen",
                )],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "datetime",
            "Date & time",
            "preferences-system-time-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::structure;
    use crate::settings::system::backends::localtime::{TZDIR, Zone};
    use crate::settings::system::backends::test_support::{FakeDateTime, Found};

    fn page(backend: &Rc<FakeDateTime>) -> Rc<DateTimePage> {
        DateTimePage::new(
            Rc::clone(backend) as Rc<dyn DateTimeBackend>,
            Rc::new(|| vec!["C.UTF-8".to_owned(), "de_DE.UTF-8".to_owned()]),
            Rc::new(|name: &str| (name == "de_DE.UTF-8").then(|| ("31.12.26".to_owned(), "Monday".to_owned()))),
        )
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        assert_eq!(structure::render(&page(&Rc::new(FakeDateTime::default())).spec()), structure::golden("datetime"));
    }

    #[test]
    fn each_control_reaches_its_backend() {
        let backend = Rc::new(FakeDateTime::default());
        let view = page(&backend);
        let found = Found::of([view.basic(), view.advanced()].concat());
        let zones = (found.choice("Time zone").options)().unwrap();
        assert_eq!(zones[1], ("America/New_York".to_owned(), "America/New York".to_owned()));
        (found.choice("Time zone").set)("America/New_York".to_owned()).unwrap();
        (found.toggle("Set the time automatically").set)(false).unwrap();
        (found.choice("Clock").set)("12h".to_owned()).unwrap();
        (found.text("Time servers").set)("time.example".to_owned()).unwrap();
        let state = backend.state.borrow().clone();
        assert_eq!(
            (state.0.as_str(), state.1, state.2.as_str(), state.3.as_str()),
            ("America/New_York", false, "12h", "time.example")
        );
        (found.text("Date and time").set)("2026-12-31 21:30".to_owned()).unwrap();
        let expected = parse("2026-12-31 21:30", &Zone::local()).unwrap();
        assert_eq!(*backend.set_at.borrow(), [expected]);
        assert_eq!(
            (found.text("Date and time").set)("tomorrow".to_owned()),
            Err(SettingError::new("type the date and time as 2026-12-31 21:30"))
        );
        let formats = (found.choice("Date format and first day of the week").options)().unwrap();
        let expected = options(&[
            ("C.UTF-8", "C.UTF-8 (not installed)"),
            ("de_DE.UTF-8", "31.12.26 · weeks start on Monday (de_DE.UTF-8)"),
        ]);
        assert_eq!(formats, expected);
        assert_eq!((found.text("Date and time").get)().unwrap().chars().count(), "2026-12-31 21:30".len());
    }

    #[test]
    fn a_manual_time_is_the_instant_python_gives() {
        let new_york = Zone::named("America/New_York", std::path::Path::new(TZDIR)).unwrap();
        assert_eq!(parse("2026-12-31 21:30", &new_york), Ok(1_798_770_600));
        assert_eq!(parse("2026-03-08 02:30", &new_york), Ok(1_772_955_000), "in the gap: the offset before it");
        assert_eq!(parse("2026-11-01 01:30", &new_york), Ok(1_793_511_000), "twice: the first");
        assert_eq!(parse_wall("2026-1- 5 9:3"), Some((2026, 1, 5, 9, 3, 0)));
        assert_eq!(parse_wall("2026-02-29 10:00"), None);
        assert_eq!(parse_wall("2026-12-31 21:300"), None, "unconverted data remains");
    }

    #[test]
    fn calendar_accounts_link_validate_and_remove_via_keyring() {
        use neodesk_services::calendar::CalendarError;
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct MemKeyring(Arc<Mutex<HashMap<(String, Provider), String>>>);

        impl Keyring for MemKeyring {
            fn store(
                &self,
                account_id: &str,
                provider: Provider,
                _label: &str,
                secret: &str,
            ) -> Result<(), CalendarError> {
                self.0.lock().unwrap().insert((account_id.to_owned(), provider), secret.to_owned());
                Ok(())
            }
            fn lookup(&self, account_id: &str, provider: Provider) -> Result<Option<String>, CalendarError> {
                Ok(self.0.lock().unwrap().get(&(account_id.to_owned(), provider)).cloned())
            }
            fn clear(&self, account_id: &str, provider: Provider) -> Result<(), CalendarError> {
                self.0.lock().unwrap().remove(&(account_id.to_owned(), provider));
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let kr = MemKeyring::default();
        let accounts =
            Rc::new(RealCalendarAccounts::with_keyring(dir.path().join("calendar.db"), Box::new(kr.clone())));
        assert_eq!(
            accounts.link(Provider::Apple, "", "", "pw"),
            Err(SettingError::new("enter the account email first"))
        );
        assert_eq!(
            accounts.link(Provider::Google, "me@gmail.com", "", "   "),
            Err(SettingError::new("enter an app-specific password or OAuth token"))
        );
        assert!(accounts.link(Provider::Microsoft, "me@outlook.com", "http://evil.example", "tok").is_err());

        let linked = accounts.link(Provider::Apple, "alex@icloud.com", "", "app-pass-123").unwrap();
        assert!(linked.contains("Apple iCloud"));
        let list = accounts.accounts().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].provider, Provider::Apple);
        assert_eq!(list[0].endpoint, neodesk_services::calendar::ICLOUD_CALDAV_URL);
        assert_eq!(kr.lookup(&list[0].id, Provider::Apple).unwrap().as_deref(), Some("app-pass-123"));

        let view = DateTimePage::with_calendar(
            Rc::new(FakeDateTime::default()),
            Rc::new(Vec::new),
            Rc::new(|_| None),
            accounts.clone(),
        );
        let rows = view.account_rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "alex@icloud.com");
        assert_eq!(rows[0].detail, "Apple iCloud \u{00b7} Linked");

        accounts.remove(&list[0].id, Provider::Apple).unwrap();
        assert_eq!(accounts.accounts().unwrap().len(), 0);
        assert_eq!(kr.lookup(&list[0].id, Provider::Apple).unwrap(), None);
    }
}
