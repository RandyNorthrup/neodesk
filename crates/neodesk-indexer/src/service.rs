// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The file-index service: a full scan at start and every [`RESCAN_INTERVAL`], live updates from inotify between.
//!
//! Changes arrive from inotify watches on every indexed folder and are written in small batches. An indexed root
//! that does not exist (deleted, moved away, not made yet) is awaited through a watch on its nearest existing
//! ancestor and indexed as soon as it appears. inotify drops events when its queue overflows (a huge copy, a big
//! checkout) and says so: the index is then rescanned at once; the periodic rescan reconciles anything else. The
//! service answers `status` and `rebuild` on the `indexer` socket. Between events it sleeps in `poll(2)`: nothing
//! runs until a folder changes, a request arrives, a batch is due or the next rescan is.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use indexmap::{IndexMap, IndexSet};
use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask};
use neodesk_core::config::{self, ConfigError};
use neodesk_core::ipc::{self, Handler, Listening};
use neodesk_core::paths::XdgDirs;
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, Signal};
use nix::sys::signalfd::{SfdFlags, SignalFd};
use serde_json::{Value, json};

use crate::store::{self, IndexState, Store};
use crate::walker::{self, Entry, Rules, Walk};

/// Changes within this long of the first are written together.
pub const FLUSH_DELAY: Duration = Duration::from_millis(300);
/// How often the whole index is rebuilt from the filesystem.
pub const RESCAN_INTERVAL: Duration = Duration::from_mins(30);
/// The service's socket name.
pub const SOCKET_NAME: &str = "indexer";
/// What every log line starts with (the journal shows it).
pub const LOG_PREFIX: &str = "neodesk-indexer";
const EVENT_BUFFER: usize = 64 * 1024;
/// What a watched folder reports: entries created, deleted, moved in or out, written and closed, or changed in
/// their attributes; and the folder itself deleted or moved away (which matters for a root, whose parent is not
/// watched, and for the ancestor an absent root is awaited through).
const WATCHED: WatchMask = WatchMask::CREATE
    .union(WatchMask::DELETE)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::CLOSE_WRITE)
    .union(WatchMask::ATTRIB)
    .union(WatchMask::DELETE_SELF)
    .union(WatchMask::MOVE_SELF)
    .union(WatchMask::ONLYDIR)
    .union(WatchMask::DONT_FOLLOW);

/// Reads the index rules afresh (from the config) when a rebuild is asked for.
pub type LoadRules = Box<dyn Fn() -> Result<Rules, ConfigError>>;

/// Write one line to the journal.
pub fn log(message: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{LOG_PREFIX}: {message}");
    let _ = out.flush();
}

/// The inotify watches, by folder and by watch (one inode may be watched under two paths: bind mounts), and the
/// indexed roots that do not exist now, each awaited through a watch on its nearest existing ancestor (no polling:
/// the ancestor reports the folder, or the next folder on the way to it, when it is created or moved in).
struct Watches {
    inotify: Inotify,
    by_folder: BTreeMap<String, WatchDescriptor>,
    by_wd: HashMap<WatchDescriptor, Vec<String>>,
    /// root -> (the nearest existing ancestor, its watch).
    awaited: BTreeMap<String, (String, WatchDescriptor)>,
}

impl Watches {
    fn new() -> io::Result<Self> {
        Ok(Self {
            inotify: Inotify::init()?,
            by_folder: BTreeMap::new(),
            by_wd: HashMap::new(),
            awaited: BTreeMap::new(),
        })
    }

    /// How many folders are followed: the watched ones and the roots awaited (as the reference counts a deleted
    /// root's monitor while it waits for the folder to come back).
    fn followed(&self) -> usize {
        self.by_folder.len() + self.awaited.len()
    }

    /// Watch `folder` unless it is watched already; whether a new watch was set up. A folder that is already
    /// gone again (removed between listing and watching) is no error: its parent reports the removal.
    fn watch_once(&mut self, folder: &str) -> bool {
        if self.by_folder.contains_key(folder) {
            return false;
        }
        match self.inotify.watches().add(folder, WATCHED) {
            Ok(wd) => {
                self.by_wd.entry(wd.clone()).or_default().push(folder.to_owned());
                self.by_folder.insert(folder.to_owned(), wd);
                true
            }
            Err(err)
                if [Errno::ENOENT, Errno::ENOTDIR].map(|e| e as i32).contains(&err.raw_os_error().unwrap_or(0)) =>
            {
                false
            }
            Err(err) => {
                log(&format!("cannot watch {folder}: {}", config::strerror(&err)));
                false
            }
        }
    }

    fn unwatch(&mut self, folder: &str) {
        let Some(wd) = self.by_folder.remove(folder) else { return };
        if let Some(folders) = self.by_wd.get_mut(&wd) {
            folders.retain(|f| f != folder);
            if folders.is_empty() {
                self.by_wd.remove(&wd);
                self.release(wd);
            }
        }
    }

    /// Remove the kernel's watch once nothing uses it (a folder's watch may also be an awaited root's ancestor's).
    fn release(&mut self, wd: WatchDescriptor) {
        if !self.by_wd.contains_key(&wd) && !self.awaited.values().any(|(_, w)| *w == wd) {
            // Fails only when the kernel already dropped the watch (the folder is gone): nothing left to do.
            let _ = self.inotify.watches().remove(wd);
        }
    }

    /// Stop watching `folder` and everything below it (`and_folder`: the folder itself too).
    fn unwatch_below(&mut self, folder: &str, and_folder: bool) {
        let prefix = format!("{folder}/");
        let mut gone: Vec<String> = self
            .by_folder
            .range(prefix.clone()..)
            .map(|(f, _)| f)
            .take_while(|f| f.starts_with(&prefix))
            .cloned()
            .collect();
        if and_folder {
            gone.push(folder.to_owned());
        }
        for watched in gone {
            self.unwatch(&watched);
        }
    }

    /// The kernel removed a watch (its folder was deleted or unmounted); the roots that were awaited through it.
    fn forget(&mut self, wd: &WatchDescriptor) -> Vec<String> {
        for folder in self.by_wd.remove(wd).unwrap_or_default() {
            self.by_folder.remove(&folder);
        }
        let roots: Vec<String> = self.awaited.iter().filter(|(_, (_, w))| w == wd).map(|(r, _)| r.clone()).collect();
        for root in &roots {
            self.awaited.remove(root);
        }
        roots
    }

    /// Stop awaiting `root`.
    fn cancel_await(&mut self, root: &str) {
        if let Some((_, wd)) = self.awaited.remove(root) {
            self.release(wd);
        }
    }

    /// Await `root`, which does not exist, through a watch on its nearest existing ancestor; false when that
    /// ancestor cannot be watched (the next rescan tries again).
    fn await_root(&mut self, root: &str) -> bool {
        let ancestor = nearest_existing(root);
        match self.inotify.watches().add(&ancestor, WATCHED) {
            Ok(wd) => {
                self.awaited.insert(root.to_owned(), (ancestor, wd));
                true
            }
            Err(err) => {
                log(&format!("cannot watch {ancestor} for {root} to come back: {}", config::strerror(&err)));
                false
            }
        }
    }

    /// The awaited roots that `name`, created or moved into the folder watched by `wd`, leads to.
    fn awaited_through(&self, wd: &WatchDescriptor, name: &str) -> Vec<String> {
        self.awaited
            .iter()
            .filter(|(root, (ancestor, w))| w == wd && next_step(ancestor, root) == walker::join(ancestor, name))
            .map(|(root, _)| root.clone())
            .collect()
    }
}

fn is_folder(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// The nearest folder above `path` that exists (the root folder at worst).
fn nearest_existing(path: &str) -> String {
    let mut folder = walker::split(path).0;
    while !folder.is_empty() && folder != "/" && !is_folder(folder) {
        folder = walker::split(folder).0;
    }
    if folder.is_empty() { "/".to_owned() } else { folder.to_owned() }
}

/// The folder one step below `ancestor` on the way to `root`.
fn next_step(ancestor: &str, root: &str) -> String {
    let rest = root.get(ancestor.len()..).unwrap_or_default().trim_start_matches('/');
    walker::join(ancestor, rest.split('/').next().unwrap_or_default())
}

/// Python's `round(value, 3)`: the decimal nearest the exact binary value, ties to even.
fn round3(value: f64) -> f64 {
    format!("{value:.3}").parse().unwrap_or(value)
}

/// Keeps the store in step with the filesystem.
pub struct Indexer {
    db: Store,
    rules: Rules,
    load_rules: Option<LoadRules>,
    watches: Watches,
    upserts: IndexMap<String, Entry>,
    removals: IndexSet<String>,
    removals_below: IndexSet<String>,
    flush_due: Option<Instant>,
    rescan_pending: bool,
    last_scan_s: f64,
}

impl Indexer {
    /// Index `rules.roots` into `db`; `load_rules` reads them afresh when a rebuild is asked for.
    ///
    /// # Errors
    /// inotify cannot be set up (the per-user instance limit is reached).
    pub fn new(db: Store, rules: Rules, load_rules: Option<LoadRules>) -> io::Result<Self> {
        Ok(Self {
            db,
            rules,
            load_rules,
            watches: Watches::new()?,
            upserts: IndexMap::new(),
            removals: IndexSet::new(),
            removals_below: IndexSet::new(),
            flush_due: None,
            rescan_pending: false,
            last_scan_s: 0.0,
        })
    }

    /// Rebuild the whole index from the filesystem and watch the folders it holds.
    ///
    /// Each folder is watched as the walk enters it, before it is read, so nothing changed during or right after
    /// the scan is missed; the index reads ready only once every folder is watched.
    pub fn rescan(&mut self) {
        self.rescan_pending = false;
        let started = Instant::now();
        let watches = &mut self.watches;
        let mut walk = Walk::roots(&self.rules, |folder| {
            watches.watch_once(folder);
        });
        let written = self.db.replace_all(&mut walk);
        let wanted: HashSet<String> = walk.folders.into_iter().collect();
        let unwanted: Vec<String> = self.watches.by_folder.keys().filter(|f| !wanted.contains(*f)).cloned().collect();
        for folder in unwanted {
            self.watches.unwatch(&folder);
        }
        self.reconcile_roots();
        let count = match written.and_then(|count| self.db.set_state(IndexState::Ready).map(|()| count)) {
            Ok(count) => count,
            Err(err) => {
                log(&format!("the index could not be written: {err}"));
                return;
            }
        };
        self.last_scan_s = started.elapsed().as_secs_f64();
        log(&format!(
            "indexed {count} entries, watching {} folders in {:.2} s",
            self.watches.by_folder.len(),
            self.last_scan_s
        ));
    }

    /// Read every event inotify has queued and queue the changes they report.
    fn read_events(&mut self) {
        let mut buffer = vec![0u8; EVENT_BUFFER];
        loop {
            let events: Vec<(WatchDescriptor, EventMask, Option<std::ffi::OsString>)> =
                match self.watches.inotify.read_events(&mut buffer) {
                    Ok(events) => events.map(|e| (e.wd, e.mask, e.name.map(std::ffi::OsStr::to_os_string))).collect(),
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        log(&format!("cannot read folder changes: {}", config::strerror(&err)));
                        return;
                    }
                };
            for (wd, mask, name) in events {
                self.changed(&wd, mask, name);
            }
        }
        self.reconcile_roots(); // a root whose watch the kernel dropped (deleted, unmounted) is awaited now
    }

    /// Queue the change one event reports.
    ///
    /// Events about a watched folder itself carry no name and are left to its parent's watch, which reports the
    /// same change with the right paths, except for an indexed root (nothing above it is watched): a root that
    /// is deleted or moved away is forgotten and awaited. Events still queued from a watch that was removed are
    /// ignored, and so are names that are not UTF-8 (they cannot be in the index). When inotify's queue
    /// overflowed, changes were lost: the whole index is rescanned at once.
    fn changed(&mut self, wd: &WatchDescriptor, mask: EventMask, name: Option<std::ffi::OsString>) {
        if mask.contains(EventMask::Q_OVERFLOW) {
            log("folder changes came faster than they could be read and some were lost; rescanning");
            self.rescan_pending = true;
            return;
        }
        if mask.contains(EventMask::IGNORED) {
            for root in self.watches.forget(wd) {
                self.find_root(&root); // the folder it was awaited through is gone: look further up
            }
            return;
        }
        if mask.intersects(EventMask::DELETE_SELF | EventMask::MOVE_SELF) {
            self.folder_gone(wd);
            return;
        }
        let Some(Ok(name)) = name.map(std::ffi::OsString::into_string) else { return };
        if mask.intersects(EventMask::CREATE | EventMask::MOVED_TO) {
            for root in self.watches.awaited_through(wd, &name) {
                self.watches.cancel_await(&root);
                self.find_root(&root); // it is back, or one more folder on the way to it is
            }
        }
        let Some(folders) = self.watches.by_wd.get(wd).cloned() else { return };
        for folder in folders {
            if self.watches.by_folder.get(&folder) != Some(wd) {
                continue; // removed by an earlier event of this batch
            }
            let path = walker::join(&folder, &name);
            if mask.intersects(EventMask::CREATE | EventMask::MOVED_TO) {
                self.added(&path, true);
            } else if mask.intersects(EventMask::DELETE | EventMask::MOVED_FROM) {
                self.removed(&path);
            } else if mask.intersects(EventMask::CLOSE_WRITE | EventMask::ATTRIB) {
                self.added(&path, false);
            }
        }
    }

    /// A watched folder was deleted or moved away: a root among its paths leaves the index with its contents,
    /// and roots awaited through it are looked for again.
    fn folder_gone(&mut self, wd: &WatchDescriptor) {
        let mut roots = self.watches.by_wd.get(wd).cloned().unwrap_or_default();
        roots.retain(|p| self.rules.roots.contains(p));
        for root in &roots {
            self.removed_below(root);
        }
        let through: Vec<String> =
            self.watches.awaited.iter().filter(|(_, (_, w))| w == wd).map(|(r, _)| r.clone()).collect();
        for root in through {
            self.watches.cancel_await(&root);
            self.find_root(&root);
        }
    }

    /// Index `root` if it exists, or await it (each configured root is always one or the other).
    fn find_root(&mut self, root: &str) {
        loop {
            if is_folder(root) {
                self.root_back(root);
                return;
            }
            if !self.watches.await_root(root) {
                return;
            }
            let ancestor = self.watches.awaited.get(root).map_or_default(|(a, _)| a.clone());
            if !is_folder(&next_step(&ancestor, root)) {
                return;
            }
            self.watches.cancel_await(root); // made between looking and watching: look again from there
        }
    }

    /// An awaited root exists again: watch and index it, as a Rebuild of that folder would.
    fn root_back(&mut self, root: &str) {
        self.watches.cancel_await(root);
        if self.watches.watch_once(root) {
            self.index_below(root, root);
            self.schedule();
        }
    }

    /// Await every configured root that does not exist, and stop awaiting roots no longer configured.
    fn reconcile_roots(&mut self) {
        let stale: Vec<String> =
            self.watches.awaited.keys().filter(|r| !self.rules.roots.contains(r)).cloned().collect();
        for root in stale {
            self.watches.cancel_await(&root);
        }
        for root in self.rules.roots.clone() {
            let followed = self.watches.by_folder.contains_key(&root) || self.watches.awaited.contains_key(&root);
            if !followed && !is_folder(&root) {
                self.find_root(&root);
            }
        }
    }

    /// Index `path` (and, for a new folder with `subtree`, everything in it).
    fn added(&mut self, path: &str, subtree: bool) {
        let (parent, name) = walker::split(path);
        if walker::SKIP_MARKERS.contains(&name) && !self.rules.roots.iter().any(|r| r == parent) {
            // The folder just became build output: drop what is inside it (the marker too), as a walk would. A
            // root's own contents are always indexed, so a marker there is an ordinary file.
            self.removed_below(parent);
            return;
        }
        let Some(root) = self.rules.root_of(path).map(str::to_owned) else { return };
        if !walker::indexable(name) || self.rules.is_excluded(path) {
            return;
        }
        let Ok(meta) = fs::symlink_metadata(path) else { return };
        let is_dir = meta.is_dir();
        if self.removals.swap_remove(path) {
            // Another one was here until now: what was below it is gone, even when this one is a folder too.
            self.removals_below.insert(path.to_owned());
        }
        self.upserts.insert(path.to_owned(), walker::make_entry(path, is_dir, walker::mtime_of(&meta), &root));
        if is_dir && subtree {
            self.index_below(path, &root);
        }
        self.schedule();
    }

    /// Queue everything below `top` (found under `root`) and watch its folders as the walk enters them.
    fn index_below(&mut self, top: &str, root: &str) {
        let mut entered = Vec::new();
        let watches = &mut self.watches;
        let mut walk = Walk::new(top, root, &self.rules, |folder| {
            if watches.watch_once(folder) {
                entered.push(folder.to_owned());
            }
        });
        for entry in walk.by_ref() {
            self.upserts.insert(entry.path.clone(), entry);
        }
        let walked: HashSet<String> = walk.folders.into_iter().collect();
        for folder in entered.iter().filter(|f| !walked.contains(*f)) {
            self.watches.unwatch(folder); // found to be build output once read
        }
    }

    /// Forget `path` and everything below it.
    fn removed(&mut self, path: &str) {
        let was_folder = self.watches.by_folder.contains_key(path) || self.upserts.get(path).is_some_and(|e| e.is_dir);
        self.upserts.swap_remove(path);
        if was_folder {
            let prefix = format!("{path}/");
            self.upserts.retain(|queued, _| !queued.starts_with(&prefix));
        }
        self.removals.insert(path.to_owned());
        self.watches.unwatch_below(path, true);
        self.schedule();
    }

    /// Forget what is inside `folder` but keep the folder.
    fn removed_below(&mut self, folder: &str) {
        let prefix = format!("{folder}/");
        self.upserts.retain(|queued, _| !queued.starts_with(&prefix));
        self.removals_below.insert(folder.to_owned());
        self.watches.unwatch_below(folder, true);
        self.schedule();
    }

    /// Write queued changes soon (changes within [`FLUSH_DELAY`] are batched).
    fn schedule(&mut self) {
        if self.flush_due.is_none() {
            self.flush_due = Some(Instant::now() + FLUSH_DELAY);
        }
    }

    /// Write queued changes now.
    pub fn flush(&mut self) {
        self.flush_due = None;
        let upserts = std::mem::take(&mut self.upserts);
        let removals = std::mem::take(&mut self.removals);
        let below = std::mem::take(&mut self.removals_below);
        if let Err(err) = self.db.apply(upserts.values(), removals.iter(), below.iter()) {
            log(&format!("changes could not be written to the index: {err}"));
        }
    }

    /// IPC: counts and timing.
    ///
    /// # Errors
    /// The index cannot be read.
    pub fn status(&self) -> Result<Value, String> {
        let (files, folders) = self.db.counts().map_err(|err| err.to_string())?;
        Ok(json!({
            "files": files,
            "folders": folders,
            "watched": self.watches.followed(),
            "last_scan_s": round3(self.last_scan_s),
        }))
    }

    /// IPC: rescan now, with the folders the config names now (Settings changes them while this runs).
    ///
    /// # Errors
    /// The config is invalid (the index is left as it is) or the index cannot be written.
    pub fn rebuild(&mut self) -> Result<Value, String> {
        if let Some(load) = &self.load_rules {
            self.rules = load().map_err(|err| err.to_string())?;
        }
        self.db.set_state(IndexState::Building).map_err(|err| err.to_string())?;
        self.rescan_pending = true;
        Ok(json!("rebuilding"))
    }

    /// How long `poll` may sleep before the next timed job (None: until something happens).
    fn sleep(&self, next_rescan: Instant) -> Duration {
        if self.rescan_pending {
            return Duration::ZERO;
        }
        let due = self.flush_due.map_or(next_rescan, |flush| flush.min(next_rescan));
        due.saturating_duration_since(Instant::now())
    }
}

/// A `poll` timeout that never wakes before `sleep` has passed (milliseconds rounded up).
fn poll_timeout(sleep: Duration) -> PollTimeout {
    let millis = sleep.as_micros().div_ceil(1000);
    PollTimeout::try_from(millis).unwrap_or(PollTimeout::MAX)
}

/// The rules the config at `dirs` names now.
///
/// # Errors
/// The config is invalid or names a folder that is neither absolute nor `~`-based.
pub fn load_rules(dirs: &XdgDirs) -> Result<Rules, ConfigError> {
    walker::rules_from(&config::load(&dirs.config_file())?, &dirs.home)
}

/// Run the indexer until SIGTERM or SIGINT.
///
/// # Errors
/// The config is invalid, or the index, socket, inotify or signal handling cannot be set up.
pub fn serve(dirs: &XdgDirs) -> Result<(), String> {
    let rules = load_rules(dirs).map_err(|err| err.to_string())?;
    let mut db = Store::open(&dirs.cache_dir().join(store::DB_NAME))?;
    if db.rebuilt_from_corruption {
        log("the index was corrupt; it was moved aside and is being rebuilt");
    }
    db.set_state(IndexState::Building).map_err(|err| err.to_string())?;
    let reload_dirs = dirs.clone();
    let indexer = Indexer::new(db, rules, Some(Box::new(move || load_rules(&reload_dirs))))
        .map_err(|err| format!("cannot follow folder changes: {}", config::strerror(&err)))?;
    let indexer = Rc::new(RefCell::new(indexer));
    let socket = dirs.socket(SOCKET_NAME).map_err(|err| err.to_string())?;
    let server = Listening::at(&socket).map_err(|err| format!("{}: {}", socket.display(), config::strerror(&err)))?;
    let mut handlers: HashMap<String, Handler> = HashMap::new();
    let for_status = Rc::clone(&indexer);
    handlers.insert("status".to_owned(), Box::new(move |_| for_status.borrow().status()));
    let for_rebuild = Rc::clone(&indexer);
    handlers.insert("rebuild".to_owned(), Box::new(move |_| for_rebuild.borrow_mut().rebuild()));

    let mut stopping = SigSet::empty();
    stopping.add(Signal::SIGTERM);
    stopping.add(Signal::SIGINT);
    stopping.thread_block().map_err(|err| format!("cannot handle signals: {err}"))?;
    let signals = SignalFd::with_flags(&stopping, SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC)
        .map_err(|err| format!("cannot handle signals: {err}"))?;

    indexer.borrow_mut().rescan_pending = true;
    let mut next_rescan = Instant::now() + RESCAN_INTERVAL;
    loop {
        let sleep = indexer.borrow().sleep(next_rescan);
        let (stop, changes, client) = {
            let held = indexer.borrow();
            let mut fds = [
                PollFd::new(signals.as_fd(), PollFlags::POLLIN),
                PollFd::new(held.watches.inotify.as_fd(), PollFlags::POLLIN),
                PollFd::new(server.listener.as_fd(), PollFlags::POLLIN),
            ];
            match poll(&mut fds, poll_timeout(sleep)) {
                Ok(_) | Err(Errno::EINTR) => {}
                Err(err) => return Err(format!("cannot wait for events: {err}")),
            }
            let ready = |fd: &PollFd| fd.revents().is_some_and(|r| r.intersects(PollFlags::POLLIN));
            (ready(&fds[0]), ready(&fds[1]), ready(&fds[2]))
        };
        if stop {
            break;
        }
        if changes {
            indexer.borrow_mut().read_events();
        }
        if client {
            // A client that connected and went away leaves nothing to answer.
            let _ = ipc::answer_one(&server.listener, &handlers);
        }
        let mut held = indexer.borrow_mut();
        let now = Instant::now();
        if held.flush_due.is_some_and(|due| due <= now) {
            held.flush();
        }
        if next_rescan <= now {
            held.rescan();
            next_rescan = Instant::now() + RESCAN_INTERVAL;
        } else if held.rescan_pending && !changes && !client {
            held.rescan();
        }
    }
    let mut held = indexer.borrow_mut();
    if held.flush_due.is_some() {
        held.flush();
    }
    drop(server);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_round_as_python_rounds_them() {
        assert!((round3(0.0) - 0.0).abs() < f64::EPSILON);
        assert_eq!(round3(1.23456).to_string(), "1.235");
        assert_eq!(round3(0.0005).to_string(), "0.001"); // 0.0005 is just above a half in binary
        assert_eq!(round3(2.0625).to_string(), "2.062", "an exact tie goes to the even digit");
    }

    #[test]
    fn poll_never_wakes_early() {
        assert_eq!(poll_timeout(Duration::from_micros(1)), PollTimeout::try_from(1u32).unwrap());
        assert_eq!(poll_timeout(Duration::ZERO), PollTimeout::ZERO);
        assert_eq!(poll_timeout(Duration::from_millis(300)), PollTimeout::try_from(300u32).unwrap());
    }
}
