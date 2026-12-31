// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The built-in ad blocker's files, shared by its service (`neodesk-adblock`), the privileged helper that switches it,
//! and the programs that show it (the network flyout and Settings).
//!
//! `systemd-resolved` asks the service before every name lookup, so the blocker works in every app. The service answers
//! "no such name" for a name on the block list, and leaves every other name to the normal lookup.

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;

use crate::helper::{self, HelperError, StatusRunner};

/// The socket unit: enabled means the ad blocker is on.
pub const SOCKET_UNIT: &str = "neodesk-adblock.socket";
/// The service that answers on the socket.
pub const SERVICE_UNIT: &str = "neodesk-adblock.service";
/// The weekly update of the block list.
pub const UPDATE_TIMER: &str = "neodesk-adblock-update.timer";
/// Names the user allows, one per line, written by `neodesk-helper`.
const ALLOWED: &str = "etc/neodesk/adblock-allowed";
/// The block list that comes with NeoDesk.
const PACKAGED: &str = "usr/share/neodesk/adblock/blocked";
/// The block list of the last weekly update.
const UPDATED: &str = "var/lib/neodesk-adblock/blocked";
/// Where `systemctl enable` links the socket unit.
const ENABLED: &str = "etc/systemd/system/sockets.target.wants/neodesk-adblock.socket";
/// The first line of a block list: this and the time it was made.
const DATE_PREFIX: &str = "# date: ";
const MAX_NAME_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;

/// The ad blocker's files below a root folder (`/`, or a test's folder).
#[derive(Debug, Clone)]
pub struct Files {
    root: PathBuf,
}

impl Default for Files {
    fn default() -> Self {
        Self::below(Path::new("/"))
    }
}

impl Files {
    /// The files below `root`.
    #[must_use]
    pub fn below(root: &Path) -> Self {
        Self { root: root.to_path_buf() }
    }

    /// The names the user allows.
    #[must_use]
    pub fn allowed(&self) -> PathBuf {
        self.root.join(ALLOWED)
    }

    /// The block list of the last weekly update.
    #[must_use]
    pub fn updated(&self) -> PathBuf {
        self.root.join(UPDATED)
    }

    /// The block lists, the newest first. The one from the package comes first when an update of NeoDesk brought a
    /// newer list than the last weekly update; the other one is there in case the first can't be read.
    #[must_use]
    pub fn blocked(&self) -> [PathBuf; 2] {
        let (packaged, updated) = (self.root.join(PACKAGED), self.updated());
        if list_time(&packaged) > list_time(&updated) { [packaged, updated] } else { [updated, packaged] }
    }

    /// Call `changed` on this thread's context when the switch, the allowed names or the list change, whichever program
    /// changes them, for as long as the result is kept.
    #[must_use]
    pub fn watch(&self, changed: impl Fn() + 'static) -> Vec<gio::FileMonitor> {
        let changed = Rc::new(changed);
        let follow = |path: PathBuf| {
            let flags = gio::FileMonitorFlags::WATCH_MOVES;
            let monitor = gio::File::for_path(path).monitor_file(flags, gio::Cancellable::NONE).ok()?;
            let changed = Rc::clone(&changed);
            monitor.connect_changed(move |_, _, _, _| changed());
            Some(monitor)
        };
        [self.root.join(ENABLED), self.allowed(), self.updated()].into_iter().filter_map(follow).collect()
    }

    /// What Settings shows about the ad blocker.
    #[must_use]
    pub fn status(&self) -> Status {
        Status {
            on: self.root.join(ENABLED).symlink_metadata().is_ok(),
            list_date: self.blocked().iter().find_map(|path| local_day(&list_time(path)?, &glib::TimeZone::local())),
            allowed: fs::read_to_string(self.allowed()).map_or_else(|_| Vec::new(), |text| names(&text).collect()),
        }
    }
}

/// The ad blocker's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Whether it is switched on.
    pub on: bool,
    /// The day the block list was made, where the user is (`Dec 30, 2026`).
    pub list_date: Option<String>,
    /// The names that are never blocked, sorted.
    pub allowed: Vec<String>,
}

/// The names in a list with one name per line; comments and anything that isn't a name are left out.
pub fn names(text: &str) -> impl Iterator<Item = String> {
    text.lines().filter_map(host_name)
}

/// The first line of a block list made at `time` (`2026-12-30T21:00:00Z`), or `None` if that isn't a time.
#[must_use]
pub fn date_line(time: &str) -> Option<String> {
    made_at(time).map(|_| format!("{DATE_PREFIX}{time}"))
}

fn made_at(time: &str) -> Option<glib::DateTime> {
    glib::DateTime::from_iso8601(time, Some(&glib::TimeZone::utc())).ok()
}

/// The day of `time` in `zone`.
fn local_day(time: &glib::DateTime, zone: &glib::TimeZone) -> Option<String> {
    time.to_timezone(zone).ok()?.format("%b %-d, %Y").ok().map(String::from)
}

/// When a block list was made.
#[must_use]
pub fn list_time(path: &Path) -> Option<glib::DateTime> {
    use std::io::{BufRead, BufReader, Read};
    let mut first = String::new();
    BufReader::new(fs::File::open(path).ok()?).take(64).read_line(&mut first).ok()?;
    made_at(first.trim_end().strip_prefix(DATE_PREFIX)?)
}

/// `raw` as a host name of two or more parts in lower case (`ads.example.com`), or `None` if it isn't one.
#[must_use]
pub fn host_name(raw: &str) -> Option<String> {
    let name = raw.trim().trim_end_matches('.');
    let label_ok = |label: &str| {
        !label.is_empty()
            && label.len() <= MAX_LABEL_LEN
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    let is_address = name.rsplit('.').next().is_some_and(|last| last.bytes().all(|b| b.is_ascii_digit()));
    (name.len() <= MAX_NAME_LEN && name.contains('.') && !is_address && name.split('.').all(label_ok))
        .then(|| name.to_ascii_lowercase())
}

/// The site in what a user typed or pasted: a name or a web address (`https://www.example.com/page?x=1`), also with
/// letters outside ASCII (`müller.example`). A `www.` in front is left out, as the page of `www.example.com` also needs
/// `example.com` and its other names.
#[must_use]
pub fn typed_site(raw: &str) -> Option<String> {
    let rest = raw.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split_once(':').map_or(host, |(host, _)| host);
    let name = if host.is_ascii() { host_name(host)? } else { host_name(&glib::hostname_to_ascii(host)?)? };
    Some(name.strip_prefix("www.").and_then(host_name).unwrap_or(name))
}

/// Switch the ad blocker on or off. This takes some tenths of a second, and asks for the password of an administrator
/// if the user isn't one.
///
/// # Errors
/// It wasn't switched; lookups go on as before.
pub fn switch(on: bool, run: StatusRunner<'_>) -> Result<(), HelperError> {
    let (mode, what) =
        if on { ("on", "The ad blocker was not switched on") } else { ("off", "The ad blocker was not switched off") };
    helper::ask(&["adblock", mode], what, run)
}

/// Never block what the user typed or pasted (a name or a web address), nor the names below it. Returns the name.
///
/// # Errors
/// `typed` has no host name, or the list wasn't changed.
pub fn allow(typed: &str, run: StatusRunner<'_>) -> Result<String, HelperError> {
    let name = typed_site(typed)
        .ok_or_else(|| HelperError(format!("{:?} is not a web address, such as shop.example.com", typed.trim())))?;
    helper::ask(&["adblock-allow", &name], "The site was not allowed", run)?;
    Ok(name)
}

/// Take `name` off the list of names that are never blocked.
///
/// # Errors
/// The list wasn't changed.
pub fn disallow(name: &str, run: StatusRunner<'_>) -> Result<(), HelperError> {
    helper::ask(&["adblock-disallow", name], "The site is still allowed", run)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn host_names_are_checked_and_made_lower_case() {
        assert_eq!(host_name(" Ads.Example.COM. "), Some("ads.example.com".to_owned()));
        assert_eq!(host_name("_dmarc.a-b.example"), Some("_dmarc.a-b.example".to_owned()));
        for bad in ["", ".", "localhost", "com", "a..b", "-a.example", "a-.example", "a b.example", "10.0.0.1", "#a.b"]
        {
            assert_eq!(host_name(bad), None, "{bad:?}");
        }
        assert_eq!(host_name(&format!("{}.example", "a".repeat(64))), None);
        assert_eq!(host_name(&format!("{}example", "ab.".repeat(90))), None);
    }

    #[test]
    fn a_typed_web_address_gives_its_site() {
        for typed in [
            "shop.example",
            "https://shop.example/a?b#c",
            "http://me:pw@SHOP.example:8080/",
            "shop.example/a:b@c",
            "https://WWW.shop.example/a",
        ] {
            assert_eq!(typed_site(typed), Some("shop.example".to_owned()), "{typed}");
        }
        assert_eq!(typed_site("https://bücher.example/"), Some("xn--bcher-kva.example".to_owned()));
        assert_eq!(typed_site("www.example"), Some("www.example".to_owned()));
        for bad in ["", "https://", "shop", "192.168.1.1", "[::1]:80", "a b.example"] {
            assert_eq!(typed_site(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_helper_is_asked_with_a_checked_name() {
        let asked = std::cell::RefCell::new(Vec::new());
        let run = |argv: &[String]| {
            asked.borrow_mut().push(argv[argv.len() - 2..].join(" "));
            Ok((0, String::new()))
        };
        switch(true, &run).unwrap();
        switch(false, &run).unwrap();
        assert_eq!(allow("https://Shop.example/a", &run), Ok("shop.example".to_owned()));
        disallow("shop.example", &run).unwrap();
        assert!(allow("shop", &run).unwrap_err().0.contains("not a web address"));
        let broken = |_: &[String]| Ok((1, "neodesk-helper: failed: it did not start\n".to_owned()));
        assert_eq!(switch(true, &broken).unwrap_err().0, "The ad blocker was not switched on: it did not start");
        assert_eq!(
            *asked.borrow(),
            ["adblock on", "adblock off", "adblock-allow shop.example", "adblock-disallow shop.example"]
        );
    }

    /// Whether `watch` notices what `change` does.
    fn noticed(files: &Files, change: impl FnOnce()) -> bool {
        let context = glib::MainContext::new();
        let seen = Rc::new(std::cell::Cell::new(false));
        let watching = || {
            let telling = Rc::clone(&seen);
            let _monitors = files.watch(move || telling.set(true));
            change();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !seen.get() && std::time::Instant::now() < end {
                if !context.iteration(false) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        };
        context.with_thread_default(watching).unwrap();
        seen.get()
    }

    #[test]
    fn a_change_by_another_program_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::below(dir.path());
        let link = dir.path().join(ENABLED);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        assert!(noticed(&files, || std::os::unix::fs::symlink("/usr/lib/systemd/system/x.socket", &link).unwrap()));
        assert!(noticed(&files, || fs::remove_file(&link).unwrap()));
        fs::create_dir_all(files.allowed().parent().unwrap()).unwrap();
        assert!(noticed(&files, || write(&files.allowed(), "shop.example\n")));
    }

    #[test]
    #[allow(deprecated)] // only when a crate next to this one asks for GLib 2.68; what replaces it is missing otherwise
    fn a_list_shows_the_day_it_was_made_where_the_user_is() {
        let made = made_at("2026-12-31T02:12:00.781Z").unwrap();
        for (zone, day) in [("-08:00", "Dec 30, 2026"), ("+01:00", "Dec 31, 2026")] {
            assert_eq!(local_day(&made, &glib::TimeZone::new(Some(zone))).unwrap(), day);
        }
    }

    #[test]
    fn status_shows_the_switch_the_newest_list_and_the_allowed_names() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::below(dir.path());
        assert_eq!(files.status(), Status { on: false, list_date: None, allowed: Vec::new() });

        let packaged = dir.path().join(PACKAGED);
        write(&packaged, "# date: 2026-12-30T12:00:00.781Z\nads.example\n");
        let shown = |time| local_day(&made_at(time).unwrap(), &glib::TimeZone::local());
        assert_eq!(files.status().list_date, shown("2026-12-30T12:00:00Z"));
        assert_eq!(files.blocked(), [packaged.clone(), files.updated()]);
        write(&files.updated(), "# date: 2027-01-06T12:00:00Z\nads.example\n");
        assert_eq!(files.status().list_date, shown("2027-01-06T12:00:00Z"));
        assert_eq!(files.blocked(), [files.updated(), packaged.clone()]);
        write(&packaged, "# date: 2027-01-06T12:00:01Z\nads.example\n");
        assert_eq!(files.blocked(), [packaged, files.updated()], "an update of NeoDesk brought a newer list");
        for no_time in ["yesterday!", "2027-01-06", ""] {
            write(&files.updated(), &format!("# date: {no_time}\n"));
            assert_eq!(list_time(&files.updated()), None, "{no_time}");
            assert_eq!(date_line(no_time), None, "{no_time}");
        }

        write(&files.allowed(), "# comment\nshop.example\nnot a name\n");
        write(&dir.path().join(ENABLED), "");
        let status = files.status();
        assert!(status.on);
        assert_eq!(status.allowed, ["shop.example"]);
    }
}
