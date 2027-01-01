// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! "Import Photos & Videos" of the `AutoPlay` notice: the import runs beside the desktop, a notice shows how far it
//! is and can cancel it, and the last notice says exactly what arrived.

use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use gtk::{gio, glib};
use neodesk_explorer_core::photo_import::{self, Outcome};
use neodesk_services::notifications::{Action, IncomingNotification, Urgency};

use super::spawn_detached;
use crate::notifications::NotificationDaemon;

/// How often the notice looks how far the import is.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long the notice stays when everything arrived.
const DONE_TIMEOUT_MS: i32 = 8_000;
/// The server's own time; a critical notice stays until it is closed.
const SERVER_TIMEOUT_MS: i32 = -1;
/// The folder in Pictures and in Videos; every card gets its own folder in it.
const FOLDER: &str = "Imports";

#[derive(Default)]
struct Progress {
    all: AtomicU64,
    done: AtomicU64,
    canceled: AtomicBool,
}

impl Progress {
    /// In percent; `None` while the card is still being looked through.
    fn percent(&self) -> Option<i32> {
        let all = self.all.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed).min(all);
        (all > 0).then(|| i32::try_from(u128::from(done) * 100 / u128::from(all)).unwrap_or(100))
    }
}

/// The user's own folder of this kind, or `name` in their home when they have not named one.
fn user_folder(kind: glib::UserDirectory, home: &Path, name: &str) -> PathBuf {
    // GLib gives the home folder itself when user-dirs.dirs says nothing; that is not a Pictures folder
    glib::user_special_dir(kind).filter(|p| p.is_absolute() && p != home).unwrap_or_else(|| home.join(name))
}

/// The label of the drive as the name of a folder.
fn folder_name(label: &str) -> String {
    let safe: String = label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '_' })
        .collect();
    let safe = safe.trim();
    if safe.is_empty() { "Removable Drive".to_owned() } else { safe.to_owned() }
}

/// The tag of an import's notices. Two cards may have the same label, and be imported at the same time.
fn next_tag() -> String {
    static IMPORTS: AtomicU64 = AtomicU64::new(0);
    format!("neodesk-import-{}", IMPORTS.fetch_add(1, Ordering::Relaxed))
}

/// Import the photos and videos of the drive at `mount_point`.
pub(super) fn start(mount_point: PathBuf, home: &Path, label: String, notifications: NotificationDaemon) {
    let folder = folder_name(&label);
    let photos = user_folder(glib::UserDirectory::Pictures, home, "Pictures").join(FOLDER).join(&folder);
    let videos = user_folder(glib::UserDirectory::Videos, home, "Videos").join(FOLDER).join(&folder);
    let tag = next_tag();
    let progress = Arc::new(Progress::default());

    let task = gio::spawn_blocking({
        let (progress, photos, videos) = (Arc::clone(&progress), photos.clone(), videos.clone());
        move || {
            let canceled = || progress.canceled.load(Ordering::Relaxed);
            let contents = photo_import::look_through(&mount_point, &canceled);
            progress.all.store(contents.bytes(), Ordering::Relaxed);
            photo_import::import(&contents, &photos, &videos, &canceled, &mut |bytes| {
                progress.done.fetch_add(bytes, Ordering::Relaxed);
            })
        }
    });

    show_progress(&notifications, &label, &tag, &progress, None);
    let looking = glib::timeout_add_local(LOOK_EVERY, {
        let (notifications, label, tag) = (notifications.clone(), label.clone(), tag.clone());
        let mut shown = None;
        move || {
            let percent = progress.percent();
            // a notice that the user has closed does not come back
            if percent != shown && notifications.shows(&tag) {
                show_progress(&notifications, &label, &tag, &progress, percent);
                shown = percent;
            }
            glib::ControlFlow::Continue
        }
    });
    glib::spawn_future_local(async move {
        let outcome = task.await.unwrap_or_else(|_| Outcome {
            failed: 1,
            reason: Some(io::Error::from(io::ErrorKind::Other)),
            ..Outcome::default()
        });
        looking.remove();
        show_outcome(&notifications, &label, tag, &outcome, (&photos, &videos));
    });
}

fn show_progress(
    notifications: &NotificationDaemon,
    label: &str,
    tag: &str,
    progress: &Arc<Progress>,
    percent: Option<i32>,
) {
    let progress = Arc::clone(progress);
    notifications.post_local(
        IncomingNotification {
            app_name: "Removable Media".to_owned(),
            app_icon: "folder-pictures".to_owned(),
            summary: "Importing photos and videos".to_owned(),
            body: format!("From {label}. Do not remove it yet."),
            actions: vec![Action { key: "cancel".to_owned(), label: "Cancel".to_owned() }],
            progress: Some(percent.unwrap_or(0)),
            transient: true,
            synchronous_tag: Some(tag.to_owned()),
            expire_timeout: 0,
            ..IncomingNotification::default()
        },
        Some(Rc::new(move |key| {
            if key == "cancel" {
                progress.canceled.store(true, Ordering::Relaxed);
            }
        })),
    );
}

fn show_outcome(
    notifications: &NotificationDaemon,
    label: &str,
    tag: String,
    outcome: &Outcome,
    (photos, videos): (&Path, &Path),
) {
    let (summary, body) = message(outcome, label, photos, videos);
    let folder = if outcome.photos == 0 && outcome.videos > 0 { videos } else { photos };
    let folder = folder.is_dir().then(|| folder.to_string_lossy().into_owned());
    notifications.post_local(
        IncomingNotification {
            app_name: "Removable Media".to_owned(),
            app_icon: "folder-pictures".to_owned(),
            summary,
            body,
            actions: folder
                .iter()
                .map(|_| Action { key: "open".to_owned(), label: "Open Imports".to_owned() })
                .collect(),
            urgency: if outcome.failed > 0 { Urgency::Critical } else { Urgency::Normal },
            synchronous_tag: Some(tag),
            expire_timeout: if outcome.failed > 0 { SERVER_TIMEOUT_MS } else { DONE_TIMEOUT_MS },
            ..IncomingNotification::default()
        },
        Some(Rc::new(move |key| {
            if let Some(folder) = folder.as_deref().filter(|_| key == "open") {
                spawn_detached("neodesk", &["explorer", folder]);
            }
        })),
    );
}

/// `2 photos and 1 video`.
fn counted(photos: usize, videos: usize) -> String {
    let some = |count: usize, one: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{count} {one}s")),
    };
    match (some(photos, "photo"), some(videos, "video")) {
        (Some(photos), Some(videos)) => format!("{photos} and {videos}"),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => "Nothing".to_owned(),
    }
}

/// `Pictures > Imports > CARD`.
fn shown(folder: &Path) -> String {
    let mut names: Vec<String> =
        folder.components().rev().take(3).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    names.reverse();
    names.join(" > ")
}

fn reason(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "There is not enough space on this PC.",
        io::ErrorKind::PermissionDenied => "NeoDesk is not allowed to read or write them.",
        io::ErrorKind::ReadOnlyFilesystem => "The folder for them cannot be written to.",
        io::ErrorKind::FileTooLarge => "They are too large for the disk they go to.",
        io::ErrorKind::NotFound => "The drive was removed, or the files were deleted.",
        _ => "The drive or the disk reported an error.",
    }
}

/// The title and the text of the last notice.
fn message(outcome: &Outcome, label: &str, photos: &Path, videos: &Path) -> (String, String) {
    let copied = outcome.photos + outcome.videos;
    let arrived = counted(outcome.photos, outcome.videos);
    let there = match outcome.already {
        0 => String::new(),
        1 => " 1 was there already.".to_owned(),
        count => format!(" {count} were there already."),
    };
    if outcome.failed > 0 {
        let title = match outcome.failed {
            1 => "1 file was not imported".to_owned(),
            count => format!("{count} files were not imported"),
        };
        let why = outcome.reason.as_ref().map_or("", reason);
        return (title, format!("{why} Do not clear {label} yet. {arrived} arrived.{there}"));
    }
    if outcome.canceled {
        return ("Import canceled".to_owned(), format!("{arrived} arrived.{there} The rest is only on {label}."));
    }
    let mut body = Vec::new();
    if copied > 0 {
        let folders: Vec<String> = [(outcome.photos, photos), (outcome.videos, videos)]
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(_, folder)| shown(folder))
            .collect();
        body.push(format!("Saved in {}.", folders.join(" and ")));
    }
    if copied > 0 && !there.is_empty() {
        body.push(there.trim_start().to_owned());
    } else if outcome.already > 0 {
        body.push(format!("All photos and videos of {label} are there already."));
    }
    match outcome.others {
        0 => {}
        1 => body.push(format!("1 other file stays on {label}.")),
        count => body.push(format!("{count} other files stay on {label}.")),
    }
    let title = match (copied, outcome.already) {
        (0, 0) => "No photos or videos found".to_owned(),
        (0, _) => "Nothing new to import".to_owned(),
        _ => format!("Imported {arrived}"),
    };
    (title, body.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(outcome: &Outcome) -> (String, String) {
        message(outcome, "CARD", Path::new("/home/me/Pictures/Imports/CARD"), Path::new("/home/me/Videos/Imports/CARD"))
    }

    fn both(title: &str, text: &str) -> (String, String) {
        (title.to_owned(), text.to_owned())
    }

    #[test]
    fn the_notice_says_what_arrived_and_where() {
        assert_eq!(
            said(&Outcome { photos: 20, videos: 1, already: 3, others: 5, ..Outcome::default() }),
            both(
                "Imported 20 photos and 1 video",
                "Saved in Pictures > Imports > CARD and Videos > Imports > CARD. 3 were there already. \
                 5 other files stay on CARD."
            )
        );
        assert_eq!(
            said(&Outcome { videos: 2, already: 1, others: 1, ..Outcome::default() }),
            both(
                "Imported 2 videos",
                "Saved in Videos > Imports > CARD. 1 was there already. 1 other file stays on CARD."
            )
        );
        assert_eq!(
            said(&Outcome { already: 4, ..Outcome::default() }),
            both("Nothing new to import", "All photos and videos of CARD are there already.")
        );
        assert_eq!(said(&Outcome::default()), both("No photos or videos found", ""));
    }

    #[test]
    fn after_a_failure_the_notice_never_says_imported() {
        let full = Some(io::Error::from(io::ErrorKind::StorageFull));
        assert_eq!(
            said(&Outcome { photos: 3, already: 1, failed: 2, reason: full, ..Outcome::default() }),
            both(
                "2 files were not imported",
                "There is not enough space on this PC. Do not clear CARD yet. 3 photos arrived. 1 was there already."
            )
        );
        assert_eq!(
            said(&Outcome { photos: 1, canceled: true, ..Outcome::default() }),
            both("Import canceled", "1 photo arrived. The rest is only on CARD.")
        );
    }

    #[test]
    fn the_progress_is_in_percent() {
        let progress = Progress::default();
        assert_eq!(progress.percent(), None);
        progress.all.store(u64::MAX, Ordering::Relaxed);
        progress.done.store(u64::MAX / 2, Ordering::Relaxed);
        assert_eq!(progress.percent(), Some(49));
        progress.done.store(u64::MAX, Ordering::Relaxed);
        assert_eq!(progress.percent(), Some(100));
    }

    #[test]
    fn a_label_becomes_a_safe_folder_name() {
        assert_eq!(folder_name("EOS_DIGITAL"), "EOS_DIGITAL");
        assert_eq!(folder_name("../x"), "___x");
        assert_eq!(folder_name("  "), "Removable Drive");
    }
}
