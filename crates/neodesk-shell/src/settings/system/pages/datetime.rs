//! Settings, Date & time page: time zone, automatic time, 12/24-hour clock; time servers, manual time, formats
//! (`neodesk.settings.pages.datetime_page`).

use std::rc::Rc;
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::pyrepr;

use crate::settings::controls::build::{choice, text, toggle};
use crate::settings::controls::{Options, PageSpec, Res, Section, SettingError, always, get, options, set};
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

/// The page's settings and their backend.
pub struct DateTimePage {
    dt: Rc<dyn DateTimeBackend>,
    locales: Locales,
    facts: LocaleFacts,
}

impl DateTimePage {
    /// Bind the page; `locales` and `facts` list the installed locales and describe one.
    #[must_use]
    pub fn new(backend: Rc<dyn DateTimeBackend>, locales: Locales, facts: LocaleFacts) -> Rc<Self> {
        Rc::new(Self { dt: backend, locales, facts })
    }

    /// The current local time, as typed into the manual field.
    #[must_use]
    pub fn now_text() -> String {
        glib::DateTime::now_local()
            .and_then(|now| now.format("%Y-%m-%d %H:%M"))
            .map(|text| text.to_string())
            .unwrap_or_default()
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
        vec![Section::new(
            "Date and time",
            vec![
                choice(
                    "Time zone",
                    get(move || Ok(z1.timezones()?.into_iter().map(|z| (z.clone(), z.replace('_', " "))).collect())),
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
        )]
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
}
