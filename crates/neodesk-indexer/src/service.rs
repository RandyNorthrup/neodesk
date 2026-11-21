//! The file-index service: a full scan at start and every [`RESCAN_INTERVAL`], live updates from inotify between.
//!
//! Changes arrive from inotify watches on every indexed folder and are written in small batches. inotify drops
//! events when its queue overflows (a huge copy, a big checkout), so the periodic rescan reconciles the index. The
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
/// their attributes. Events about the folder itself are not needed (its parent reports them with the right path).
const WATCHED: WatchMask = WatchMask::CREATE
    .union(WatchMask::DELETE)
    .union(WatchMask::MOVED_FROM)
    .union(WatchMask::MOVED_TO)
    .union(WatchMask::CLOSE_WRITE)
    .union(WatchMask::ATTRIB)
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

/// The inotify watches, by folder and by watch (one inode may be watched under two paths: bind mounts).
struct Watches {
    inotify: Inotify,
    by_folder: BTreeMap<String, WatchDescriptor>,
    by_wd: HashMap<WatchDescriptor, Vec<String>>,
}

impl Watches {
    fn new() -> io::Result<Self> {
        Ok(Self { inotify: Inotify::init()?, by_folder: BTreeMap::new(), by_wd: HashMap::new() })
    }

    /// Watch `folder` unless it is watched already; whether a new watch was set up.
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
                // Fails only when the kernel already dropped the watch (the folder is gone): nothing left to do.
                let _ = self.inotify.watches().remove(wd);
            }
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

    /// The kernel removed a watch (its folder was deleted or unmounted).
    fn forget(&mut self, wd: &WatchDescriptor) {
        for folder in self.by_wd.remove(wd).unwrap_or_default() {
            self.by_folder.remove(&folder);
        }
    }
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
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => return,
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
    }

    /// Queue the change one event reports.
    ///
    /// Events about a watched folder itself (it was moved or deleted) carry no name and are ignored: the parent
    /// folder's watch reports the same change with the right paths. So are events still queued from a watch that
    /// was removed, and names that are not UTF-8 (they cannot be in the index).
    fn changed(&mut self, wd: &WatchDescriptor, mask: EventMask, name: Option<std::ffi::OsString>) {
        if mask.contains(EventMask::IGNORED) {
            self.watches.forget(wd);
            return;
        }
        let Some(folders) = self.watches.by_wd.get(wd).cloned() else { return };
        let Some(Ok(name)) = name.map(std::ffi::OsString::into_string) else { return };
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
        self.removals.shift_remove(path);
        self.upserts.insert(path.to_owned(), walker::make_entry(path, is_dir, walker::mtime_of(&meta), &root));
        if is_dir && subtree {
            let mut entered = Vec::new();
            let watches = &mut self.watches;
            let mut walk = Walk::new(path, &root, &self.rules, |folder| {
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
        self.schedule();
    }

    /// Forget `path` and everything below it.
    fn removed(&mut self, path: &str) {
        let prefix = format!("{path}/");
        self.upserts.retain(|queued, _| queued != path && !queued.starts_with(&prefix));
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
            "watched": self.watches.by_folder.len(),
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
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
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
