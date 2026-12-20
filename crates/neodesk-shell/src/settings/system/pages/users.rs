// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings → Users & accounts: current account details and local human accounts on this machine.

use std::process::{Command, Stdio};
use std::rc::Rc;

use crate::settings::controls::build::{action, info, rows};
use crate::settings::controls::{PageSpec, Res, Row, Section, SettingError, get};
use crate::settings::system::backends::users::UsersBackend;

/// Users & accounts page bound to a [`UsersBackend`].
pub struct UsersPage {
    backend: Rc<dyn UsersBackend>,
}

impl UsersPage {
    /// Construct the page backed by `backend`.
    #[must_use]
    pub fn new(backend: Rc<dyn UsersBackend>) -> Rc<Self> {
        Rc::new(Self { backend })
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
                let role = if u.is_admin { "Administrator" } else { "Standard user" };
                Row::new(
                    &u.display_name,
                    &format!("{} · {} · UID {}", u.username, role, u.uid),
                    Vec::new(),
                    "avatar-default-symbolic",
                )
            })
            .collect())
    }

    /// Build the [`PageSpec`] for Settings.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        PageSpec::basic_only("users", "Users & accounts", "system-users-symbolic", move || {
            let (b_name, b_user, b_role, b_shell, p_list) = (
                Rc::clone(&page.backend),
                Rc::clone(&page.backend),
                Rc::clone(&page.backend),
                Rc::clone(&page.backend),
                Rc::clone(&page),
            );
            vec![
                Section::new(
                    "Your account",
                    vec![
                        info("Display name", get(move || Ok(b_name.current_user()?.display_name))),
                        info("Username", get(move || Ok(b_user.current_user()?.username))),
                        info(
                            "Account type",
                            get(move || {
                                Ok(if b_role.current_user()?.is_admin {
                                    "Administrator".to_owned()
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
                Section::new(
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
                ),
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::system::backends::users::LocalUser;

    struct FakeUsers(Vec<LocalUser>);

    impl UsersBackend for FakeUsers {
        fn current_user(&self) -> Res<LocalUser> {
            Ok(self.0[0].clone())
        }
        fn local_users(&self) -> Res<Vec<LocalUser>> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn users_page_formats_admin_and_standard_rows() {
        let backend = Rc::new(FakeUsers(vec![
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
        ]));
        let page = UsersPage::new(backend);
        let list = page.user_rows().expect("rows");
        assert_eq!(list.len(), 2);
        assert!(list[0].detail.contains("Administrator"));
        assert!(list[1].detail.contains("Standard user"));
    }
}
