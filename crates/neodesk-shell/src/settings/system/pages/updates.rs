// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings → System updates: unified 1-click NeoDesk OS, security, system, app, and firmware updater.

use std::rc::Rc;

use neodesk_services::disks::SnapshotSource;
use neodesk_services::updates::UpdateChannel;

use crate::settings::controls::build::{action, choice, info, rows};
use crate::settings::controls::{PageSpec, Res, Row, RowAction, Section, SettingError, get, set};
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

    /// Plain-English headline summarizing all pending NeoDesk OS, security, system, app, and firmware updates.
    ///
    /// # Errors
    /// Update provider check failed unexpectedly.
    pub fn status_text(&self) -> Res<String> {
        Ok(self.backend.summary()?.headline())
    }

    /// Active update channel wire ID (`"stable"` or `"testing"`).
    ///
    /// # Errors
    /// Update provider check failed unexpectedly.
    pub fn channel_value(&self) -> Res<String> {
        Ok(self.backend.summary()?.repo.channel.as_str().to_owned())
    }

    /// Update channel status line shown in Advanced diagnostics.
    ///
    /// # Errors
    /// Update provider check failed unexpectedly.
    pub fn channel_health_text(&self) -> Res<String> {
        let sum = self.backend.summary()?;
        if sum.repo.configured {
            Ok(format!("Connected ({} channel — Cloudflare global CDN)", sum.repo.channel.label()))
        } else {
            Ok("Ready — will activate automatically on your next 1-click update".to_owned())
        }
    }

    /// Reboot status shown when a kernel upgrade was installed since boot.
    ///
    /// # Errors
    /// Update provider check failed unexpectedly.
    pub fn kernel_status_text(&self) -> Res<String> {
        let sum = self.backend.summary()?;
        if sum.reboot_required {
            Ok(format!("Restart recommended (running {}, newer kernel installed)", sum.running_kernel))
        } else if sum.running_kernel.is_empty() {
            Ok("Up to date".to_owned())
        } else {
            Ok(format!("Running latest installed kernel ({})", sum.running_kernel))
        }
    }

    /// Categorized rows listing every pending update across NeoDesk OS, security, system, apps, and firmware.
    ///
    /// # Errors
    /// Update provider check failed unexpectedly.
    pub fn update_rows(&self) -> Res<Vec<Row>> {
        let summary = self.backend.summary()?;
        Ok(summary
            .items
            .into_iter()
            .map(|u| {
                Row::new(
                    &u.name,
                    &format!("{} · {} → {}", u.category.badge(), u.current, u.next),
                    Vec::new(),
                    u.category.icon(),
                )
            })
            .collect())
    }

    /// Rollback protection status based on whether `/` is on Btrfs.
    #[must_use]
    pub fn snapshot_status_text(&self) -> String {
        match self.backend.root_fstype().as_deref() {
            Some(fs) if fs.eq_ignore_ascii_case("btrfs") => {
                "Active (Btrfs) — automatic snapshot before every update · hold Shift at boot to roll back".to_owned()
            }
            Some(other) => {
                format!("Not active on {other} root — Btrfs installs enable automatic pre-update boot rollback")
            }
            None => "Btrfs rollback checks root filesystem automatically before updates".to_owned(),
        }
    }

    /// Saved system snapshots with 1-click Delete on NeoDesk-managed snapshots.
    #[must_use]
    pub fn snapshot_rows(&self) -> Vec<Row> {
        self.backend
            .snapshots()
            .into_iter()
            .map(|snap| {
                let title = snap
                    .timestamp
                    .as_deref()
                    .map_or_else(|| snap.description.clone(), |ts| format!("{ts} — {}", snap.description));
                let detail = match snap.source {
                    SnapshotSource::NeoDesk => format!("Boot menu rollback · {}", snap.id),
                    SnapshotSource::Snapper => format!("Snapper ({}) · #{}", snap.target, snap.id),
                    SnapshotSource::Btrfs => format!("Btrfs subvolume · {}", snap.target),
                };
                let mut actions = Vec::new();
                if snap.source == SnapshotSource::NeoDesk {
                    let b = Rc::clone(&self.backend);
                    let id = snap.id;
                    actions.push(RowAction::new("Delete", move || b.delete_snapshot(&id)).destructive());
                }
                Row::new(&title, &detail, actions, "document-revert-symbolic")
            })
            .collect()
    }

    /// Build the [`PageSpec`] for Settings.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let page = Rc::clone(self);
        let page_adv = Rc::clone(self);
        PageSpec::new(
            "updates",
            "System updates",
            "software-update-available-symbolic",
            move || {
                let p_status = Rc::clone(&page);
                let b_all = Rc::clone(&page.backend);
                let p_list = Rc::clone(&page);
                let p_chan = Rc::clone(&page);
                let b_chan = Rc::clone(&page.backend);
                let p_snap_status = Rc::clone(&page);
                let b_snap_create = Rc::clone(&page.backend);
                let p_snap_rows = Rc::clone(&page);
                vec![
                    Section::new(
                        "One-click updates",
                        vec![
                            info("Status", get(move || p_status.status_text())),
                            action(
                                "Update everything now",
                                get(move || b_all.install_all_updates().map(Some)),
                                "Installs all NeoDesk OS, custom runtime, security, system, app, and firmware updates in one click",
                                false,
                            ),
                        ],
                    ),
                    Section::new(
                        "System snapshots & rollback",
                        vec![
                            info("Rollback protection", get(move || Ok(p_snap_status.snapshot_status_text()))),
                            action(
                                "Create recovery snapshot now",
                                get(move || b_snap_create.create_snapshot().map(Some)),
                                "Captures an instant bootable Btrfs system snapshot and adds it to the Limine boot menu",
                                false,
                            ),
                            rows(
                                "Saved recovery snapshots",
                                get(move || Ok(p_snap_rows.snapshot_rows())),
                                "No recovery snapshots yet — created automatically before every system update on Btrfs",
                                "Hold Shift during startup to boot directly into any saved snapshot",
                            ),
                        ],
                    ),
                    Section::new(
                        "Update channel",
                        vec![choice(
                            "Release channel",
                            get(|| {
                                Ok(vec![
                                    (
                                        UpdateChannel::Stable.as_str().to_owned(),
                                        UpdateChannel::Stable.label().to_owned(),
                                    ),
                                    (
                                        UpdateChannel::Testing.as_str().to_owned(),
                                        UpdateChannel::Testing.label().to_owned(),
                                    ),
                                ])
                            }),
                            get(move || p_chan.channel_value()),
                            set(move |raw: String| {
                                let ch = UpdateChannel::parse(&raw)
                                    .ok_or_else(|| SettingError(format!("unknown channel '{raw}'")))?;
                                b_chan.set_update_channel(ch)
                            }),
                            "Stable delivers verified NeoDesk OS and security releases; Testing previews upcoming updates",
                        )],
                    ),
                    Section::new(
                        "Available updates",
                        vec![rows(
                            "Ready to install",
                            get(move || p_list.update_rows()),
                            "Everything is up to date — NeoDesk checks automatically in the background",
                            "",
                        )],
                    ),
                ]
            },
            move || {
                let p_health = Rc::clone(&page_adv);
                let p_kern = Rc::clone(&page_adv);
                let b_term = Rc::clone(&page_adv.backend);
                vec![Section::new(
                    "Update server & tools",
                    vec![
                        info("NeoDesk update channel", get(move || p_health.channel_health_text())),
                        info("Kernel status", get(move || p_kern.kernel_status_text())),
                        action(
                            "Review updates in Terminal",
                            get(move || b_term.launch_upgrade().map(Some)),
                            "Opens NeoDesk Terminal running sudo pacman -Syu for interactive package review",
                            false,
                        ),
                    ],
                )]
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use neodesk_services::disks::SnapshotInfo;
    use neodesk_services::updates::{RepoConfig, UpdateCategory, UpdateItem, UpdateSource, UpdateSummary};

    use super::*;

    struct FakeUpdates {
        items: Vec<UpdateItem>,
        channel: RefCell<UpdateChannel>,
        launched: Cell<bool>,
        installed_all: Cell<bool>,
        snapshots: RefCell<Vec<SnapshotInfo>>,
    }

    impl UpdatesBackend for FakeUpdates {
        fn summary(&self) -> Res<UpdateSummary> {
            Ok(UpdateSummary {
                installed_neodesk: "0.1.0".to_owned(),
                latest_neodesk: Some("0.1.0".to_owned()),
                items: self.items.clone(),
                reboot_required: false,
                running_kernel: "6.14.0-arch1-1".to_owned(),
                repo: RepoConfig {
                    configured: true,
                    channel: *self.channel.borrow(),
                    server_url: "https://neodesk-updates.objectipy.workers.dev/stable/$arch".to_owned(),
                },
            })
        }
        fn install_all_updates(&self) -> Res<String> {
            self.installed_all.set(true);
            Ok("All updates installed".to_owned())
        }
        fn set_update_channel(&self, channel: UpdateChannel) -> Res<()> {
            *self.channel.borrow_mut() = channel;
            Ok(())
        }
        fn launch_upgrade(&self) -> Res<String> {
            self.launched.set(true);
            Ok("launched".to_owned())
        }
        fn root_fstype(&self) -> Option<String> {
            Some("btrfs".to_owned())
        }
        fn snapshots(&self) -> Vec<SnapshotInfo> {
            self.snapshots.borrow().clone()
        }
        fn create_snapshot(&self) -> Res<String> {
            Ok("created snapshot".to_owned())
        }
        fn delete_snapshot(&self, name: &str) -> Res<String> {
            self.snapshots.borrow_mut().retain(|s| s.id != name);
            Ok(format!("deleted {name}"))
        }
    }

    #[test]
    fn updates_page_categorises_and_lists_pending_updates() {
        let fake = Rc::new(FakeUpdates {
            items: vec![
                UpdateItem {
                    name: "wine-neodesk".to_owned(),
                    current: "11.10-1".to_owned(),
                    next: "11.10-2".to_owned(),
                    category: UpdateCategory::NeoDesk,
                    source: UpdateSource::Pacman,
                },
                UpdateItem {
                    name: "mesa".to_owned(),
                    current: "26.3.0-1".to_owned(),
                    next: "26.3.1-1".to_owned(),
                    category: UpdateCategory::Security,
                    source: UpdateSource::Pacman,
                },
            ],
            channel: RefCell::new(UpdateChannel::Stable),
            launched: Cell::new(false),
            installed_all: Cell::new(false),
            snapshots: RefCell::new(vec![SnapshotInfo {
                id: "neodesk-20261218-034512-pre-update".to_owned(),
                source: SnapshotSource::NeoDesk,
                timestamp: Some("2026-12-18 03:45:12".to_owned()),
                description: "Automatic snapshot before system update".to_owned(),
                target: "@snapshots/neodesk-20261218-034512-pre-update".to_owned(),
            }]),
        });
        let page = UpdatesPage::new(Rc::clone(&fake) as Rc<dyn UpdatesBackend>);
        assert_eq!(page.status_text().expect("status"), "2 updates ready (1 NeoDesk OS · 1 Security)");
        assert_eq!(page.channel_value().expect("channel"), "stable");
        assert!(page.snapshot_status_text().contains("Active (Btrfs)"));
        let snaps = page.snapshot_rows();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].actions.len(), 1);
        assert_eq!(snaps[0].actions[0].label, "Delete");
        let rows = page.update_rows().expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "wine-neodesk");
        assert_eq!(rows[0].detail, "NeoDesk OS · 11.10-1 → 11.10-2");
        assert_eq!(rows[1].title, "mesa");
        assert_eq!(rows[1].detail, "Security · 26.3.0-1 → 26.3.1-1");
    }
}
