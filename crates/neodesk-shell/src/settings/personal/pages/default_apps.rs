// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Apps > Default apps: one row per role with Reset; every file type, searchable; Reset all
//! (`neodesk.settings.pages.default_apps`).

use std::cell::RefCell;
use std::rc::Rc;

use neodesk_core::pyrepr::strip;

use crate::settings::controls::build::{NOTHING_HERE, action, choice, group, rows, search};
use crate::settings::controls::{Control, Options, PageSpec, Res, Row, RowAction, Section, always, get, set};
use crate::settings::personal::backends::default_apps::{Defaults, ROLES, Role, TERMINAL};

/// At most this many file types are listed.
pub const TYPES_SHOWN: usize = 25;
/// Two letters narrow over a thousand types usefully.
pub const MIN_QUERY: usize = 2;

/// Every role, the terminal last.
#[must_use]
pub fn all_roles() -> Vec<Role> {
    ROLES.iter().copied().chain([TERMINAL]).collect()
}

fn with_none(apps: Options, current: &str, none: &str) -> Options {
    if apps.iter().any(|(id, _)| id == current) {
        return apps;
    }
    std::iter::once((String::new(), none.to_owned())).chain(apps).collect()
}

/// The page's settings and its backend.
pub struct DefaultAppsPage {
    defaults: Rc<dyn Defaults>,
    query: RefCell<String>,
}

impl DefaultAppsPage {
    /// The page of `defaults`.
    #[must_use]
    pub fn new(defaults: Rc<dyn Defaults>) -> Rc<Self> {
        Rc::new(Self { defaults, query: RefCell::new(String::new()) })
    }

    /// A menu of apps for one role.
    fn role(&self, role: Role) -> Control {
        let (listing, reading, writing) =
            (Rc::clone(&self.defaults), Rc::clone(&self.defaults), Rc::clone(&self.defaults));
        choice(
            role.label,
            always(move || {
                let apps = listing.role_apps(&role);
                with_none(apps, &listing.role_default(&role), "None chosen")
            }),
            always(move || reading.role_default(&role)),
            set(move |app_id: String| writing.set_role(&role, &app_id)),
            "",
        )
    }

    /// Reset per role.
    #[must_use]
    pub fn reset_rows(&self) -> Vec<Row> {
        all_roles()
            .into_iter()
            .map(|role| {
                let current = self.defaults.role_default(&role);
                let detail =
                    if current.is_empty() { "System default".to_owned() } else { self.defaults.app_name(&current) };
                let defaults = Rc::clone(&self.defaults);
                let reset = RowAction::new("Reset", move || {
                    defaults.reset_role(&role)?;
                    Ok(format!("{}: back to the system default", role.label))
                });
                Row::new(role.label, &detail, vec![reset], "")
            })
            .collect()
    }

    /// A menu per file type matching the search.
    #[must_use]
    pub fn type_controls(&self) -> Vec<Control> {
        let query = self.query.borrow().clone();
        if strip(&query).chars().count() < MIN_QUERY {
            return Vec::new();
        }
        self.defaults.file_types(&query, TYPES_SHOWN).iter().map(|t| self.type_choice(t)).collect()
    }

    fn type_choice(&self, content_type: &str) -> Control {
        let (listing, reading, writing) =
            (Rc::clone(&self.defaults), Rc::clone(&self.defaults), Rc::clone(&self.defaults));
        let (listed, read, written) = (content_type.to_owned(), content_type.to_owned(), content_type.to_owned());
        choice(
            content_type,
            always(move || with_none(listing.capable(&listed), &listing.default(&listed), "None")),
            always(move || reading.default(&read)),
            set(
                move |app_id: String| {
                    if app_id.is_empty() { writing.reset(&written) } else { writing.set_default(&written, &app_id) }
                },
            ),
            "",
        )
    }

    /// Back to the system defaults for every role and searched type.
    ///
    /// # Errors
    /// The defaults cannot be saved.
    pub fn reset_all(&self) -> Res<String> {
        let mut types: Vec<String> = ROLES.iter().flat_map(|r| r.types.iter().map(|t| (*t).to_owned())).collect();
        let query = self.query.borrow().clone();
        if !query.is_empty() {
            types.extend(self.defaults.file_types(&query, TYPES_SHOWN));
        }
        let count = self.defaults.reset_all(&types)?;
        Ok(format!("{count} file types back to the system defaults"))
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let page = Rc::clone(self);
        vec![
            Section::new("Default apps", all_roles().into_iter().map(|role| self.role(role)).collect()),
            Section::new(
                "Reset",
                vec![rows("Back to the system default", always(move || page.reset_rows()), NOTHING_HERE, "")],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (reading, writing, matching, resetting) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![Section::new(
            "File types",
            vec![
                search(
                    "Search file types",
                    always(move || reading.query.borrow().clone()),
                    set(move |value: String| {
                        writing.query.replace(value);
                        Ok(())
                    }),
                    "pdf, image/png, markdown…",
                    false,
                ),
                group(
                    "Matching file types",
                    always(move || matching.type_controls()),
                    "Type at least two letters to search",
                    "",
                ),
                action(
                    "Reset all",
                    get(move || resetting.reset_all().map(Some)),
                    "Every role and the file types found above",
                    true,
                ),
            ],
        )]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "default-apps",
            "Default apps",
            "applications-system-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::personal::pages::appearance::tests::controls;
    use crate::settings::structure;

    /// The Python tests' `FakeDefaults`: two apps for every role, A the web browser, calls recorded.
    #[derive(Default)]
    struct FakeDefaults {
        calls: RefCell<Vec<String>>,
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    impl Defaults for FakeDefaults {
        fn role_apps(&self, _role: &Role) -> Vec<(String, String)> {
            pairs(&[("a.desktop", "App A"), ("b.desktop", "App B")])
        }
        fn role_default(&self, role: &Role) -> String {
            if role.key == "web" { "a.desktop".to_owned() } else { String::new() }
        }
        fn set_role(&self, role: &Role, app_id: &str) -> Res<()> {
            self.calls.borrow_mut().push(format!("role {} {app_id}", role.key));
            Ok(())
        }
        fn reset_role(&self, role: &Role) -> Res<()> {
            self.calls.borrow_mut().push(format!("reset {}", role.key));
            Ok(())
        }
        fn file_types(&self, query: &str, _limit: usize) -> Vec<String> {
            if query.contains("pdf") { vec!["application/pdf".to_owned()] } else { Vec::new() }
        }
        fn capable(&self, _content_type: &str) -> Vec<(String, String)> {
            pairs(&[("a.desktop", "App A")])
        }
        fn default(&self, _content_type: &str) -> String {
            String::new()
        }
        fn set_default(&self, content_type: &str, app_id: &str) -> Res<()> {
            self.calls.borrow_mut().push(format!("type {content_type} {app_id}"));
            Ok(())
        }
        fn reset(&self, content_type: &str) -> Res<()> {
            self.calls.borrow_mut().push(format!("reset-type {content_type}"));
            Ok(())
        }
        fn reset_all(&self, content_types: &[String]) -> Res<usize> {
            Ok(content_types.len())
        }
        fn app_name(&self, app_id: &str) -> String {
            app_id.to_owned() // as GIO names an app that is not installed
        }
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let page = DefaultAppsPage::new(Rc::new(<FakeDefaults as Default>::default()));
        assert_eq!(structure::render(&page.spec()), structure::golden("default-apps"));
    }

    #[test]
    fn roles_types_and_resets_reach_the_backend() {
        let backend = Rc::new(<FakeDefaults as Default>::default());
        let page = DefaultAppsPage::new(Rc::clone(&backend) as Rc<dyn Defaults>);
        let found = controls(&page.spec());
        let Some(Control::Choice(mail)) = found.get("Mail") else { panic!("no Mail") };
        assert_eq!((mail.set)("b.desktop".into()), Ok(()));
        let rows = page.reset_rows();
        let terminal = rows.iter().find(|r| r.title == "Terminal").unwrap_or_else(|| panic!("no Terminal"));
        assert_eq!(
            (terminal.actions[0].run)(String::new()),
            Ok(Some("Terminal: back to the system default".to_owned()))
        );
        assert!(page.type_controls().is_empty());
        let Some(Control::Search(search)) = found.get("Search file types") else { panic!("no search") };
        assert_eq!((search.set)("p".into()), Ok(()));
        assert!(page.type_controls().is_empty(), "one letter does not search");
        assert_eq!((search.set)("pdf".into()), Ok(()));
        let types = page.type_controls();
        let [Control::Choice(pdf)] = types.as_slice() else { panic!("not one type") };
        assert_eq!(
            ((pdf.options)()),
            Ok(vec![(String::new(), "None".to_owned()), ("a.desktop".to_owned(), "App A".to_owned())])
        );
        assert_eq!((pdf.set)("a.desktop".into()), Ok(()));
        assert_eq!((pdf.set)(String::new()), Ok(()));
        assert_eq!(page.reset_all(), Ok("33 file types back to the system defaults".to_owned()));
        assert_eq!(
            backend.calls.borrow().as_slice(),
            ["role mail b.desktop", "reset terminal", "type application/pdf a.desktop", "reset-type application/pdf"]
        );
    }
}
