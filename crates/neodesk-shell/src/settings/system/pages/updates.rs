//! Settings → System updates: Arch Linux pending upgrades list and interactive terminal updater.

use std::rc::Rc;

use crate::settings::controls::build::{action, info, rows};
use crate::settings::controls::{PageSpec, Res, Row, Section, get};
use crate::settings::system::backends::updates::UpdatesBackend;

/// System updates page bound to an [`UpdatesBackend`].
pub struct UpdatesPage {
    backend: Rc<dyn UpdatesBackend>,
}

impl UpdatesPage {
    /// Construct the page backed by `backend`.
    #[must_use]
    pub fn new(backend: Rc<dyn UpdatesBackend>) -> Rc<Self> {
        Rc::new(Self { backend })
    }

    /// Status summary string (`"Your system is up to date"` or `"N updates available"`).
    ///
    /// # Errors
    /// Package query failed.
    pub fn status_text(&self) -> Res<String> {
        let count = self.backend.pending_updates()?.len();
        Ok(match count {
            0 => "Your system is up to date".to_owned(),
            1 => "1 update available".to_owned(),
            n => format!("{n} updates available"),
        })
    }

    /// Rows listing each upgradable Arch package.
    ///
    /// # Errors
    /// Package query failed.
    pub fn update_rows(&self) -> Res<Vec<Row>> {
        let updates = self.backend.pending_updates()?;
        Ok(updates
            .into_iter()
            .map(|u| {
                Row::new(
                    &u.package,
                    &format!("{} → {}", u.current, u.next),
                    Vec::new(),
                    "software-update-available-symbolic",
                )
            })
            .collect())
    }

    /// Build the [`PageSpec`] for Settings.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        PageSpec::basic_only("updates", "System updates", "software-update-available-symbolic", move || {
            let (p_status, p_list, b_upgrade) =
                (Rc::clone(&page), Rc::clone(&page), Rc::clone(&page.backend));
            vec![
                Section::new(
                    "Software updates",
                    vec![
                        info("Status", get(move || p_status.status_text())),
                        action(
                            "Run system update",
                            get(move || b_upgrade.launch_upgrade().map(Some)),
                            "Opens an interactive terminal running sudo pacman -Syu",
                            false,
                        ),
                    ],
                ),
                Section::new(
                    "Pending packages",
                    vec![rows(
                        "Available upgrades",
                        get(move || p_list.update_rows()),
                        "No pending package updates",
                        "",
                    )],
                ),
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::settings::system::backends::updates::PendingUpdate;

    struct FakeUpdates {
        items: Vec<PendingUpdate>,
        launched: Cell<bool>,
    }

    impl UpdatesBackend for FakeUpdates {
        fn pending_updates(&self) -> Res<Vec<PendingUpdate>> {
            Ok(self.items.clone())
        }
        fn launch_upgrade(&self) -> Res<String> {
            self.launched.set(true);
            Ok("launched".to_owned())
        }
    }

    #[test]
    fn updates_page_summarises_and_lists_pending_packages() {
        let fake = Rc::new(FakeUpdates {
            items: vec![PendingUpdate {
                package: "mesa".to_owned(),
                current: "25.0.1-1".to_owned(),
                next: "25.0.2-1".to_owned(),
            }],
            launched: Cell::new(false),
        });
        let page = UpdatesPage::new(Rc::clone(&fake) as Rc<dyn UpdatesBackend>);
        assert_eq!(page.status_text().expect("status"), "1 update available");
        let rows = page.update_rows().expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "mesa");
        assert_eq!(rows[0].detail, "25.0.1-1 → 25.0.2-1");
    }
}
