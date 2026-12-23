// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/Application/AppLifecycleHelper.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/MainPageViewModel.cs (MIT)

//! What a window opened with nothing given shows (SET-GEN-03, Settings › General › Startup settings): Home ("Open
//! a new tab"), the tabs of the window closed last ("Continue where you left off": `SaveSessionTabs` keeps them,
//! with the one that was shown, in `$XDG_STATE_HOME/neodesk/explorer/session`, Q8), or the pages chosen ("Open a
//! specific page or pages"). Search results are kept as the folder searched, as Files keeps a tab's folder.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::JoinHandle;

use gtk::gio;
use gtk::gio::prelude::FileExt;
use neodesk_core::config::ExplorerConfig;
use neodesk_explorer_core::address::{HOME_NAME, NETWORK_NAME, Place, SETTINGS_NAME};

/// The state file, below `$XDG_STATE_HOME`.
const FILE: &str = "neodesk/explorer/session";
/// While the process runs, this file is there (WIN-08): found at a start, the run before ended without closing (it
/// crashed, or was killed).
const RUNNING: &str = "neodesk/explorer/running";
/// The tabs restored after the last crash (`LastCrashedTabList`): the same tabs crashing again are not restored again.
const CRASHED: &str = "neodesk/explorer/crashed-session";
/// Its first line: the tab that was shown.
const SHOWN: &str = "shown=";

/// The session file of `state_home`.
#[must_use]
pub fn file(state_home: &Path) -> PathBuf {
    state_home.join(FILE)
}

fn line_of(place: &Place) -> String {
    match place {
        Place::Home => HOME_NAME.to_owned(),
        Place::Network(None) => NETWORK_NAME.to_owned(),
        Place::Network(Some(host)) => format!("\\\\{host}"),
        Place::Settings => SETTINGS_NAME.to_owned(),
        Place::Folder(uri) | Place::Search { root: uri, .. } => uri.clone(),
    }
}

fn place_of(line: &str) -> Option<Place> {
    match line {
        "" => None,
        HOME_NAME => Some(Place::Home),
        NETWORK_NAME => Some(Place::Network(None)),
        SETTINGS_NAME => Some(Place::Settings),
        _ if line.starts_with("\\\\") => Some(Place::Network(Some(line.trim_start_matches('\\').to_owned()))),
        _ if line.starts_with('/') => Some(Place::path(Path::new(line))),
        uri => Some(Place::Folder(uri.to_owned())),
    }
}

/// The text kept for tabs at `places`, `shown` the one shown.
#[must_use]
pub fn render(places: &[Place], shown: usize) -> String {
    let mut text = format!("{SHOWN}{shown}\n");
    for place in places {
        text.push_str(&line_of(place));
        text.push('\n');
    }
    text
}

/// The tabs `text` keeps, and the one shown (garbled lines are left out; a session of no tab is none).
#[must_use]
pub fn parse(text: &str) -> Option<(Vec<Place>, usize)> {
    let mut lines = text.lines();
    let shown = lines.next()?.strip_prefix(SHOWN)?.parse::<usize>().ok()?;
    let places: Vec<Place> = lines.filter_map(place_of).collect();
    if places.is_empty() {
        return None;
    }
    let shown = shown.min(places.len() - 1);
    Some((places, shown))
}

/// Write `text` as the session file at `path`; a file that cannot be written is told in the log.
fn write(path: &Path, text: &str) {
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| neodesk_core::paths::write_atomic(path, text));
    if let Err(err) = written {
        gtk::glib::g_warning!("neodesk-explorer", "{}: the session is not kept: {err}", path.display());
    }
}

/// Keeps the tabs in the session file as they change (`SaveSessionTabs`), on a thread of its own: the file is written
/// durably (`write_atomic` syncs it to the disk), and a window never waits for that. On the GTK thread each sync took
/// about 20 ms on the reference machine, three times before Super+E's window was drawn and once more before a
/// folder's or a search's first items were (AC-FILES-1-1, 1-2, 1-5). Tabs kept while the thread is still writing are
/// coalesced: only the newest is written next. The same tabs again are not written again.
pub struct Keeper {
    path: PathBuf,
    queue: RefCell<Option<mpsc::Sender<String>>>,
    worker: RefCell<Option<JoinHandle<()>>>,
    kept: RefCell<String>,
}

impl Keeper {
    /// The keeper of `state_home`'s session file.
    #[must_use]
    pub fn new(state_home: &Path) -> Self {
        let path = file(state_home);
        let (queue, asked) = mpsc::channel::<String>();
        let target = path.clone();
        let worker = std::thread::Builder::new()
            .name("session".to_owned())
            .spawn(move || {
                while let Ok(mut text) = asked.recv() {
                    // only the newest of what was asked meanwhile is worth writing
                    while let Ok(newer) = asked.try_recv() {
                        text = newer;
                    }
                    write(&target, &text);
                }
            })
            .map_err(|err| gtk::glib::g_warning!("neodesk-explorer", "the session is kept on the GTK thread: {err}"))
            .ok();
        let queue = worker.is_some().then_some(queue);
        Self { path, queue: RefCell::new(queue), worker: RefCell::new(worker), kept: RefCell::default() }
    }

    /// Keep the tabs at `places`, `shown` the one shown.
    pub fn keep(&self, places: &[Place], shown: usize) {
        let text = render(places, shown);
        if *self.kept.borrow() == text {
            return; // on disk already, or on its way
        }
        self.kept.replace(text.clone());
        let unsent = match self.queue.borrow().as_ref() {
            Some(queue) => queue.send(text).err().map(|refused| refused.0),
            None => Some(text),
        };
        if let Some(text) = unsent {
            write(&self.path, &text); // no thread to write it (it could not start, or has finished)
        }
    }

    /// The tabs kept last: those kept in this run, whether on disk yet or still on their way, else the session
    /// file's (a window opened meanwhile shows the newest, not the file one write behind).
    #[must_use]
    pub fn last(&self) -> Option<(Vec<Place>, usize)> {
        let kept = self.kept.borrow();
        if kept.is_empty() {
            std::fs::read_to_string(&self.path).ok().and_then(|text| parse(&text))
        } else {
            parse(&kept)
        }
    }

    /// Wait until what was kept is on disk (the process is ending); anything kept after is written at once.
    pub fn finish(&self) {
        drop(self.queue.take());
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            gtk::glib::g_warning!("neodesk-explorer", "{}: the session may not be kept", self.path.display());
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Keep only tabs that are still reachable (non-local URIs, `Home`, `Settings`, or existing local folders),
/// adjusting `shown` to stay in range. Prevents deleted `/tmp/...` tabs from popping up error pages after a reboot.
fn prune_missing_local_folders(places: Vec<Place>, shown: usize) -> Option<(Vec<Place>, usize)> {
    let mut kept = Vec::with_capacity(places.len());
    let mut next_shown = 0_usize;
    for (idx, place) in places.into_iter().enumerate() {
        let valid = match &place {
            Place::Folder(uri) | Place::Search { root: uri, .. } if uri.starts_with("file://") => {
                gio::File::for_uri(uri).path().is_none_or(|p| p.exists())
            }
            _ => true,
        };
        if valid {
            if idx <= shown {
                next_shown = kept.len();
            }
            kept.push(place);
        }
    }
    if kept.is_empty() { None } else { Some((kept, next_shown)) }
}

/// The desktop session a run belongs to: the compositor's instance (`HYPRLAND_INSTANCE_SIGNATURE`, or else the
/// current kernel boot ID + logind session ID + Wayland display in its runtime folder). A run from a previous boot
/// or login ended with that desktop session — never mistaken for an in-session crash.
#[must_use]
pub fn instance() -> String {
    std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_else(|_| {
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map_or_else(String::new, |s| s.trim().to_owned());
        let session_id = std::env::var("XDG_SESSION_ID").unwrap_or_default();
        let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
        format!("{boot_id}:{session_id}:{runtime}/{display}")
    })
}

/// The process starts (`App.OnLaunched`) in the desktop session `instance`: the tabs to restore when the run before,
/// in the same session, crashed (`AppLifecycleHelper`'s unhandled-exception path: `RestoreTabsOnStartup` with
/// `LastSessionTabList`, unless they are `LastCrashedTabList`, which keeps a session that crashes File Explorer from
/// being restored over and over). The running mark keeps the instance and the process.
#[must_use]
pub fn begin(state_home: &Path, instance: &str) -> Option<(Vec<Place>, usize)> {
    let running = state_home.join(RUNNING);
    let before = std::fs::read_to_string(&running).ok();
    let mark = running
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| neodesk_core::paths::write_atomic(&running, &format!("{instance}\n{}\n", std::process::id())));
    if let Err(err) = mark {
        gtk::glib::g_warning!("neodesk-explorer", "{}: a crash will not be noticed: {err}", running.display());
    }
    // a run of this desktop session that did not end: it crashed (one of another session ended with it)
    if before.as_deref().and_then(|text| text.lines().next()) != Some(instance) {
        return None;
    }
    let session = std::fs::read_to_string(file(state_home)).ok()?;
    let last_crash = state_home.join(CRASHED);
    if std::fs::read_to_string(&last_crash).ok().as_deref() == Some(session.as_str()) {
        return None; // these tabs crashed it before: not again
    }
    if let Err(err) = neodesk_core::paths::write_atomic(&last_crash, &session) {
        gtk::glib::g_warning!("neodesk-explorer", "{}: {err}", last_crash.display());
    }
    let (places, shown) = parse(&session)?;
    prune_missing_local_folders(places, shown)
}

/// The process ends cleanly: the next start is not a crash's.
pub fn end(state_home: &Path) {
    let _ = std::fs::remove_file(state_home.join(RUNNING)); // not there: nothing to say
}

/// What a window opened with nothing given shows: its tabs and the one shown (`MainPageViewModel.OnNavigatedToAsync`).
#[must_use]
pub fn startup(options: &ExplorerConfig, session: &Keeper) -> (Vec<Place>, usize) {
    let home = || (vec![Place::Home], 0);
    match options.startup.as_str() {
        "pages" => {
            let pages: Vec<Place> = options.startup_pages.iter().filter_map(|page| place_of(page)).collect();
            if pages.is_empty() { home() } else { (pages, 0) }
        }
        "continue" => {
            session.last().and_then(|(places, shown)| prune_missing_local_folders(places, shown)).unwrap_or_else(home)
        }
        _ => home(),
    }
}

/// The last session's tabs to keep as closed tabs (Ctrl+Shift+T reopens them) when the window opened with nothing
/// given does not show them (`MainPageViewModel.OnNavigatedToAsync`: `PushRecentTab(LastSessionTabList)` unless
/// "Continue where you left off").
#[must_use]
pub fn reopenable(options: &ExplorerConfig, session: &Keeper) -> Vec<Place> {
    if options.startup == "continue" {
        return Vec::new();
    }
    session.last().map_or_default(|(places, _)| places)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keep `places` and wait until they are on disk.
    fn save(state_home: &Path, places: &[Place], shown: usize) {
        let keeper = Keeper::new(state_home);
        keeper.keep(places, shown);
        keeper.finish();
    }

    #[test]
    fn the_newest_tabs_are_kept_whole_and_none_is_lost() {
        let state = tempfile::tempdir().unwrap();
        let keeper = Keeper::new(state.path());
        let folder = |n: usize| Place::Folder(format!("file:///srv/{n}"));
        for n in 0..50 {
            keeper.keep(&[Place::Home, folder(n)], 1);
        }
        keeper.keep(&[Place::Home, folder(49)], 1); // the same again: nothing more to write
        keeper.finish();
        let text = std::fs::read_to_string(file(state.path())).unwrap();
        assert_eq!(parse(&text), Some((vec![Place::Home, folder(49)], 1)), "the newest tabs, whole");
        keeper.keep(&[folder(7)], 0); // after the thread has finished: written at once, not lost
        assert_eq!(read(state.path()), Some((vec![folder(7)], 0)));
        assert!(
            std::fs::read_dir(file(state.path()).parent().unwrap()).unwrap().count() == 1,
            "no temporary file is left beside it"
        );
    }

    fn read(state_home: &Path) -> Option<(Vec<Place>, usize)> {
        parse(&std::fs::read_to_string(file(state_home)).ok()?)
    }

    #[test]
    fn a_crash_restores_the_session_once() {
        let state = tempfile::tempdir().unwrap();
        let places = vec![Place::Home, Place::Folder("file:///srv".to_owned())];
        assert_eq!(begin(state.path(), SESSION), None, "a first start");
        save(state.path(), &places, 1);
        end(state.path());
        assert_eq!(begin(state.path(), SESSION), None, "after a clean end");
        // it crashed: the next start restores the tabs
        assert_eq!(begin(state.path(), SESSION), Some((places.clone(), 1)));
        // and crashed again with the same tabs: they are not restored again
        assert_eq!(begin(state.path(), SESSION), None);
        save(state.path(), &places[..1], 0);
        assert_eq!(begin(state.path(), SESSION), Some((places[..1].to_vec(), 0)), "other tabs are");
    }

    const SESSION: &str = "hyprland-1";

    #[test]
    fn a_run_ended_with_its_desktop_session_is_no_crash() {
        let state = tempfile::tempdir().unwrap();
        let places = vec![Place::Folder("file:///srv".to_owned())];
        assert_eq!(begin(state.path(), SESSION), None, "a first start");
        save(state.path(), &places, 0);
        // a logout: the compositor went first, the run never ended; the next login is another instance
        assert_eq!(begin(state.path(), "hyprland-2"), None, "a new desktop session restores nothing");
        // that run (of hyprland-2) is then killed: under its own instance it is a crash
        assert_eq!(begin(state.path(), "hyprland-2"), Some((places, 0)));
    }

    #[test]
    fn a_session_is_kept_and_read_back() {
        let places = vec![
            Place::Home,
            Place::Folder("file:///tmp/a%20b".to_owned()),
            Place::Settings,
            Place::Search { root: "file:///srv".to_owned(), query: "x".to_owned() },
        ];
        let text = render(&places, 2);
        let (read, shown) = parse(&text).unwrap();
        assert_eq!(shown, 2);
        assert_eq!(read[..3], places[..3]);
        assert_eq!(read[3], Place::Folder("file:///srv".to_owned()), "a search keeps its folder");
        assert_eq!(parse("shown=9\nHome\n"), Some((vec![Place::Home], 0)), "the shown tab is one of them");
        assert_eq!(parse("garbled"), None);
        assert_eq!(parse("shown=0\n"), None, "no tab: no session");
    }

    #[test]
    fn startup_follows_the_setting() {
        let state = tempfile::tempdir().unwrap();
        let session = Keeper::new(state.path());
        let mut options = ExplorerConfig::default();
        assert_eq!(options.startup, "new-tab", "the default opens to Home each time");
        assert_eq!(startup(&options, &session), (vec![Place::Home], 0), "no session yet: Home");
        session.keep(&[Place::Settings, Place::Home], 1);
        assert_eq!(
            startup(&options, &session),
            (vec![Place::Home], 0),
            "default opens to Home even with prior session"
        );
        options.startup = "continue".to_owned();
        assert_eq!(startup(&options, &session), (vec![Place::Settings, Place::Home], 1));
        options.startup = "pages".to_owned();
        options.startup_pages = vec!["Home".to_owned(), "/srv".to_owned()];
        assert_eq!(startup(&options, &session), (vec![Place::Home, Place::path(Path::new("/srv"))], 0));
        options.startup_pages.clear();
        assert_eq!(startup(&options, &session), (vec![Place::Home], 0), "no page chosen: Home");
    }

    #[test]
    fn the_last_session_is_reopenable_unless_it_is_continued() {
        let state = tempfile::tempdir().unwrap();
        let session = Keeper::new(state.path());
        let mut options = ExplorerConfig { startup: "new-tab".to_owned(), ..ExplorerConfig::default() };
        assert_eq!(reopenable(&options, &session), [], "no session yet");
        session.keep(&[Place::Settings, Place::Home], 1);
        assert_eq!(reopenable(&options, &session), [Place::Settings, Place::Home], "every tab, in order");
        options.startup = "pages".to_owned();
        assert_eq!(reopenable(&options, &session), [Place::Settings, Place::Home]);
        options.startup = "continue".to_owned();
        assert_eq!(reopenable(&options, &session), [], "shown, not kept as closed");
    }

    #[test]
    fn a_window_opens_the_tabs_kept_last_on_disk_or_not() {
        let state = tempfile::tempdir().unwrap();
        let options = ExplorerConfig { startup: "continue".to_owned(), ..ExplorerConfig::default() };
        save(state.path(), &[Place::Settings], 0);
        // a state folder that cannot be written: what is kept now never reaches the disk
        let unwritable = state.path().join("not-a-folder");
        std::fs::write(&unwritable, "").unwrap();
        let session = Keeper::new(&unwritable);
        session.keep(&[Place::Home, Place::Settings], 1);
        assert_eq!(startup(&options, &session), (vec![Place::Home, Place::Settings], 1), "the newest, not the file's");
        let fresh = Keeper::new(state.path());
        assert_eq!(startup(&options, &fresh), (vec![Place::Settings], 0), "nothing kept yet in this run: the file's");
    }

    #[test]
    fn missing_local_folders_are_pruned_on_recovery_and_startup() {
        let state = tempfile::tempdir().unwrap();
        let gone_dir = tempfile::tempdir().unwrap();
        let gone_place = Place::path(gone_dir.path());
        drop(gone_dir);

        assert_eq!(begin(state.path(), SESSION), None);
        save(state.path(), std::slice::from_ref(&gone_place), 0);
        // Vanished /tmp folder must not auto-open a broken crash-recovery window on startup.
        assert_eq!(begin(state.path(), SESSION), None);

        // And "continue where you left off" falls back to Home when all saved local paths vanished.
        let keeper = Keeper::new(state.path());
        let options = ExplorerConfig { startup: "continue".to_owned(), ..ExplorerConfig::default() };
        assert_eq!(startup(&options, &keeper), (vec![Place::Home], 0));
    }
}
