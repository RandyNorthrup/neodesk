// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings → Printers & scanners: CUPS printers, default destination, pause/resume, test page, and print jobs.

use std::rc::Rc;

use crate::settings::controls::build::rows;
use crate::settings::controls::{PageSpec, Res, Row, RowAction, Section, get};
use crate::settings::system::backends::printers::PrintersBackend;

/// Printers & scanners page bound to a [`PrintersBackend`].
pub struct PrintersPage {
    backend: Rc<dyn PrintersBackend>,
}

impl PrintersPage {
    /// Create the page backed by `backend`.
    #[must_use]
    pub fn new(backend: Rc<dyn PrintersBackend>) -> Rc<Self> {
        Rc::new(Self { backend })
    }

    /// Configured printers with Default / Pause / Resume / Test page / Remove actions.
    ///
    /// # Errors
    /// CUPS is unavailable.
    pub fn printer_rows(self: &Rc<Self>) -> Res<Vec<Row>> {
        let Ok(printers) = self.backend.printers() else { return Ok(Vec::new()) };
        Ok(printers
            .into_iter()
            .map(|p| {
                let mut detail = p.status.clone();
                if p.is_default {
                    detail.push_str(" · Default");
                }
                let mut actions = Vec::new();
                if !p.is_default {
                    let (b, name) = (Rc::clone(&self.backend), p.name.clone());
                    actions.push(RowAction::new("Set default", move || b.set_default(&name)));
                }
                let (b_toggle, name_toggle, next_enabled) = (Rc::clone(&self.backend), p.name.clone(), !p.enabled);
                actions.push(RowAction::new(if p.enabled { "Pause" } else { "Resume" }, move || {
                    b_toggle.set_enabled(&name_toggle, next_enabled)
                }));
                let (b_test, name_test) = (Rc::clone(&self.backend), p.name.clone());
                actions.push(RowAction::new("Test page", move || b_test.print_test_page(&name_test)));
                let (b_rm, name_rm) = (Rc::clone(&self.backend), p.name.clone());
                actions.push(RowAction::new("Remove", move || b_rm.remove_printer(&name_rm)).destructive());
                Row::new(&p.name, &detail, actions, "printer-symbolic")
            })
            .collect())
    }

    /// Active print jobs with Cancel action.
    ///
    /// # Errors
    /// CUPS is unavailable.
    pub fn job_rows(self: &Rc<Self>) -> Res<Vec<Row>> {
        let Ok(jobs) = self.backend.jobs() else { return Ok(Vec::new()) };
        Ok(jobs
            .into_iter()
            .map(|j| {
                let (b, id) = (Rc::clone(&self.backend), j.id.clone());
                Row::new(
                    &j.id,
                    &format!("{} · {}", j.owner, j.size),
                    vec![RowAction::new("Cancel", move || b.cancel_job(&id)).destructive()],
                    "document-print-symbolic",
                )
            })
            .collect())
    }

    /// Discovered network/USB printers with 1-click Add action.
    #[must_use]
    pub fn discovered_rows(self: &Rc<Self>) -> Vec<Row> {
        let Ok(found) = self.backend.discovered_printers() else { return Vec::new() };
        found
            .into_iter()
            .map(|d| {
                let (b, name, uri) = (Rc::clone(&self.backend), d.queue_name, d.uri.clone());
                Row::new(
                    &d.label,
                    &d.uri,
                    vec![RowAction::new("Add", move || b.add_printer(&name, &uri))],
                    "printer-network-symbolic",
                )
            })
            .collect()
    }

    /// Network printer addition row (`name uri`).
    #[must_use]
    pub fn add_rows(self: &Rc<Self>) -> Vec<Row> {
        let b = Rc::clone(&self.backend);
        vec![Row::new(
            "Add printer by address",
            "Enter a printer name and address separated by a space (e.g. Office ipp://192.168.1.50/ipp/print)",
            vec![RowAction::with_text("Add…", "Office ipp://192.168.1.50/ipp/print", move |input| {
                let mut parts = input.split_whitespace();
                let (Some(name), Some(uri), None) = (parts.next(), parts.next(), parts.next()) else {
                    return Err(crate::settings::controls::SettingError::new(
                        "enter a printer name followed by its address",
                    ));
                };
                b.add_printer(name, uri)
            })],
            "list-add-symbolic",
        )]
    }

    /// Build the [`PageSpec`] for Settings.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (p1, p2, p3, p4) = (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        PageSpec::basic_only("printers", "Printers & scanners", "printer-symbolic", move || {
            let (p1, p2, p3, p4) = (Rc::clone(&p1), Rc::clone(&p2), Rc::clone(&p3), Rc::clone(&p4));
            vec![
                Section::new(
                    "Printers",
                    vec![
                        rows(
                            "Configured printers",
                            get(move || p1.printer_rows()),
                            "No printers configured",
                            "Manage printers, default destination, and test pages",
                        ),
                        rows(
                            "Available on your network",
                            get(move || Ok(p4.discovered_rows())),
                            "No printers found on your network",
                            "Network and USB printers detected automatically",
                        ),
                        rows(
                            "Add printer manually",
                            get(move || Ok(p3.add_rows())),
                            "",
                            "Add a printer by address if it does not appear above",
                        ),
                    ],
                ),
                Section::new(
                    "Print queue",
                    vec![rows("Active jobs", get(move || p2.job_rows()), "No active print jobs", "")],
                ),
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::settings::system::backends::printers::{PrintJob, Printer};

    struct FakePrinters {
        printers: RefCell<Vec<Printer>>,
        jobs: RefCell<Vec<PrintJob>>,
        added: RefCell<Vec<(String, String)>>,
    }

    impl PrintersBackend for FakePrinters {
        fn printers(&self) -> Res<Vec<Printer>> {
            Ok(self.printers.borrow().clone())
        }
        fn jobs(&self) -> Res<Vec<PrintJob>> {
            Ok(self.jobs.borrow().clone())
        }
        fn set_default(&self, name: &str) -> Res<String> {
            for p in self.printers.borrow_mut().iter_mut() {
                p.is_default = p.name == name;
            }
            Ok(format!("{name} set as default"))
        }
        fn set_enabled(&self, name: &str, enabled: bool) -> Res<String> {
            for p in self.printers.borrow_mut().iter_mut() {
                if p.name == name {
                    p.enabled = enabled;
                }
            }
            Ok(name.to_owned())
        }
        fn print_test_page(&self, name: &str) -> Res<String> {
            Ok(format!("test {name}"))
        }
        fn cancel_job(&self, id: &str) -> Res<String> {
            self.jobs.borrow_mut().retain(|j| j.id != id);
            Ok(format!("canceled {id}"))
        }
        fn add_printer(&self, name: &str, uri: &str) -> Res<String> {
            self.added.borrow_mut().push((name.to_owned(), uri.to_owned()));
            Ok(format!("added {name}"))
        }
        fn remove_printer(&self, name: &str) -> Res<String> {
            self.printers.borrow_mut().retain(|p| p.name != name);
            Ok(format!("removed {name}"))
        }
    }

    #[test]
    fn printers_page_lists_printers_jobs_and_adds_printer() {
        let fake = Rc::new(FakePrinters {
            printers: RefCell::new(vec![Printer {
                name: "Brother".to_owned(),
                status: "Idle".to_owned(),
                enabled: true,
                is_default: false,
            }]),
            jobs: RefCell::new(vec![PrintJob {
                id: "Brother-1".to_owned(),
                owner: "alice".to_owned(),
                size: "4096 B".to_owned(),
            }]),
            added: RefCell::new(Vec::new()),
        });
        let page = PrintersPage::new(Rc::clone(&fake) as Rc<dyn PrintersBackend>);
        let p_rows = page.printer_rows().expect("rows");
        assert_eq!(p_rows.len(), 1);
        assert_eq!(p_rows[0].title, "Brother");
        let j_rows = page.job_rows().expect("jobs");
        assert_eq!(j_rows.len(), 1);
        (j_rows[0].actions[0].run)(String::new()).expect("cancel");
        assert!(fake.jobs.borrow().is_empty());

        let add = page.add_rows();
        (add[0].actions[0].run)("Office ipp://192.168.1.50/ipp/print".to_owned()).expect("add");
        assert_eq!(fake.added.borrow().len(), 1);
    }
}
