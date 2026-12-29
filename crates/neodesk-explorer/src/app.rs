// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The resident File Explorer process (WIN-03, WIN-10, Q18): one process for every window, kept running like
//! `explorer.exe` with nothing shown when no window is open. Keys reach it through its socket
//! (`neodesk explorer [PATH…]`, Super+E and Super+F: `open`), other apps through `org.freedesktop.FileManager1`
//! (`ShowFolders`, `ShowItems`, `ShowItemProperties`: the launcher's Ctrl+Enter, the viewer's "show in folder",
//! `xdg-open` on a folder through the desktop entry). Each opening is timed from the key's process start to the
//! window's first frame (AC-FILES-1-1), and `stats` reports it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::ipc::{self, Handler};
use neodesk_explorer_core::address::Place;
use serde_json::{Map, Value, json};

use crate::services::Services;
use crate::window::{Owner, Window};

/// The bus name other apps ask to show folders.
pub const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const FILE_MANAGER_XML: &str = r#"<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItems"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItemProperties"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  </interface>
</node>"#;
/// Openings kept for the statistics.
const SAMPLES_KEPT: usize = 500;
const P95: usize = 95;
const PERCENT: usize = 100;

/// The resident process.
pub struct Explorer {
    app: gtk::Application,
    services: Rc<Services>,
    windows: RefCell<Vec<Rc<Window>>>,
    openings: RefCell<VecDeque<f64>>,
    /// The "can't find" message on screen, if one is.
    told: RefCell<Option<crate::dialogs::Message>>,
    /// No window was opened yet in this run (`App.CanRestorePreviousSession`, the server's first client): the last
    /// session's tabs are for the first window only.
    first_window: Cell<bool>,
    me: RefCell<Weak<Explorer>>,
}

impl Owner for Explorer {
    fn new_window(&self, places: Vec<Place>) {
        self.open_window(places, None);
    }
}

/// What a path or URI given to File Explorer means.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// A folder to show (or somewhere that cannot be asked now: its page says why).
    Folder(Place),
    /// An item (by its URI) to show selected in its folder.
    Item(Place, String),
    /// Nothing is there. Its folder, when that is.
    Missing(Option<Place>),
}

/// The file a path, Windows drive path (`D:\Projects`), or URI names.
fn file_of(target: &str) -> gio::File {
    if let Ok(dirs) = neodesk_core::paths::resolve()
        && let Some(resolved) = neodesk_core::drives::resolve_drive_path(target, &dirs)
    {
        return gio::File::for_path(resolved);
    }
    if !target.starts_with('/') && glib::uri_parse_scheme(target).is_some() {
        gio::File::for_uri(target)
    } else {
        gio::File::for_path(target)
    }
}

fn target_of(file: &gio::File) -> Target {
    let folder = |f: &gio::File| Place::Folder(f.uri().to_string());
    let kind = |f: &gio::File| {
        f.query_info("standard::type", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).map(|i| i.file_type())
    };
    match kind(file) {
        Ok(gio::FileType::Directory | gio::FileType::Mountable | gio::FileType::Shortcut) => {
            Target::Folder(folder(file))
        }
        Ok(_) => match file.parent() {
            Some(parent) => Target::Item(folder(&parent), file.uri().to_string()),
            None => Target::Folder(folder(file)),
        },
        Err(err) if err.matches(gio::IOErrorEnum::NotFound) || err.matches(gio::IOErrorEnum::NotDirectory) => {
            // a link whose target went away is an item of its folder all the same
            let link = file.query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE);
            let parent = file.parent().filter(|p| kind(p).is_ok_and(|k| k == gio::FileType::Directory));
            match parent {
                Some(parent) if link == gio::FileType::SymbolicLink => {
                    Target::Item(folder(&parent), file.uri().to_string())
                }
                parent => Target::Missing(parent.map(|p| folder(&p))),
            }
        }
        Err(_) => Target::Folder(folder(file)), // not mounted, not allowed, unreachable: the folder's page says it
    }
}

/// "File Explorer can't find …", one line for each of `files`.
fn cannot_find(files: &[gio::File]) -> String {
    let line = |f: &gio::File| crate::strings::with_texts(crate::strings::CANNOT_FIND, &[f.parse_name().as_str()]);
    files.iter().map(line).collect::<Vec<_>>().join("\n")
}

impl Explorer {
    /// The process's state.
    pub fn new(app: &gtk::Application, services: Rc<Services>) -> Rc<Self> {
        let explorer = Rc::new(Self {
            app: app.clone(),
            services,
            windows: RefCell::default(),
            openings: RefCell::default(),
            told: RefCell::default(),
            first_window: Cell::new(true),
            me: RefCell::default(),
        });
        explorer.me.replace(Rc::downgrade(&explorer));
        explorer
    }

    fn owner(&self) -> Weak<dyn Owner> {
        let me: Weak<Explorer> = self.me.borrow().clone();
        me
    }

    /// A window showing `places` (Home when empty); `started` is the key's start, to time its first frame.
    pub fn open_window(&self, places: Vec<Place>, started: Option<f64>) -> Rc<Window> {
        let window = Window::new(&self.app, &self.services, self.owner(), places);
        self.first_window.set(false);
        let weak = self.me.borrow().clone();
        let closing = Rc::downgrade(&window);
        window.window.connect_close_request(move |_| {
            if let (Some(explorer), Some(window)) = (weak.upgrade(), closing.upgrade()) {
                window.commit_renames();
                // App.Window_Closed: the tabs are kept for "Continue where you left off" (SET-GEN-03)
                let (places, shown) = window.places();
                explorer.services.session.keep(&places, shown);
                explorer.windows.borrow_mut().retain(|w| !Rc::ptr_eq(w, &window));
                neodesk_core::memory::settle();
            }
            glib::Propagation::Proceed
        });
        self.windows.borrow_mut().push(Rc::clone(&window));
        self.time_first_frame(&window.window, started);
        self.draw_ahead_after_first_frame(&window.window);
        window.window.present();
        // a problem met while starting (a garbled state file) is told once, never fatal (AC-FILES-1-11)
        let problems: Vec<String> = self.services.problems.borrow_mut().drain(..).collect();
        if !problems.is_empty() {
            crate::dialogs::tell(window.window.upcast_ref(), crate::strings::APP_NAME, &problems.join("\n"));
        }
        window
    }

    /// Once `window` has drawn its first frame, and nothing else waits: draw the items' pictures ahead at the sizes
    /// shown (`icons::draw_ahead`).
    fn draw_ahead_after_first_frame(&self, window: &gtk::ApplicationWindow) {
        let services = Rc::clone(&self.services);
        window.connect_realize(move |window| {
            let Some(clock) = window.frame_clock() else { return };
            let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
            let (once, services, shown) = (Rc::clone(&handler), Rc::clone(&services), window.downgrade());
            let id = clock.connect_after_paint(move |clock| {
                if let Some(id) = once.borrow_mut().take() {
                    clock.disconnect(id);
                }
                let (services, shown) = (Rc::clone(&services), shown.clone());
                glib::idle_add_local_full(glib::Priority::LOW, move || {
                    if let Some(window) = shown.upgrade() {
                        let details = crate::views::details_icon(services.details_size());
                        let sizes = [details, crate::views::grid_icon(services.grid_size())];
                        crate::icons::draw_ahead(&sizes, window.scale_factor());
                    }
                    glib::ControlFlow::Break
                });
            });
            handler.replace(Some(id));
        });
    }

    fn time_first_frame(&self, window: &gtk::ApplicationWindow, started: Option<f64>) {
        let Some(started) = started else { return };
        let weak = self.me.borrow().clone();
        window.connect_realize(move |window| {
            let Some(clock) = window.frame_clock() else { return };
            let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
            let (once, weak) = (Rc::clone(&handler), weak.clone());
            let id = clock.connect_after_paint(move |clock| {
                if let Some(id) = once.borrow_mut().take() {
                    clock.disconnect(id);
                }
                if let (Some(explorer), Some(now)) = (weak.upgrade(), ipc::boot_clock_now()) {
                    let mut openings = explorer.openings.borrow_mut();
                    if openings.len() == SAMPLES_KEPT {
                        openings.pop_front();
                    }
                    openings.push_back((now - started) * 1000.0);
                }
            });
            handler.replace(Some(id));
        });
    }

    /// `neodesk explorer [PATH…]`: a new window (Windows' Win+E), showing the paths given; with nothing given and a
    /// window minimised, that window comes back instead (the taskbar button's click, as minimise is emulated).
    ///
    /// # Errors
    /// What is not there, as it was also told on screen; what is there was opened.
    pub fn open(&self, targets: &[String], started: Option<f64>) -> Result<(), String> {
        if targets.is_empty() {
            let minimised = self.windows.borrow().iter().find(|w| w.is_minimised()).cloned();
            if let Some(window) = minimised {
                window.restore();
                return Ok(());
            }
            // Settings › General › Startup settings (SET-GEN-03)
            let (places, shown) = crate::session::startup(&self.services.options(), &self.services.session);
            // the last session's tabs, when this window does not show them, are its closed tabs
            let reopenable = if self.first_window.get() {
                crate::session::reopenable(&self.services.options(), &self.services.session)
            } else {
                Vec::new()
            };
            let window = self.open_window(places, started);
            window.select(shown);
            window.keep_closed(reopenable);
            return Ok(());
        }
        let mut places = Vec::new();
        let mut images = Vec::new();
        let mut archives = Vec::new();
        let mut missing = Vec::new();
        for target in targets {
            let file = file_of(target);
            if let Some(path) = file.path()
                && path.is_file()
            {
                if neodesk_core::drives::is_mountable_disk_image(&path) {
                    images.push(path);
                    continue;
                }
                if crate::archive::is_archive(&path) {
                    archives.push(path);
                    continue;
                }
            }
            match target_of(&file) {
                Target::Folder(place) => places.push((place, Vec::new())),
                Target::Item(place, uri) => places.push((place, vec![uri])),
                Target::Missing(_) => missing.push(file),
            }
        }
        // OpenTabInExistingInstance (WIN-03): each is a new tab of the last window, brought forward
        let existing = self.services.open_in_existing().then(|| self.windows.borrow().last().cloned()).flatten();
        if let Some(window) = existing.filter(|_| !places.is_empty() || !images.is_empty() || !archives.is_empty()) {
            for (place, select) in places {
                window.show_place(place, select);
            }
            for img in images {
                window.mount_and_open_image(img);
            }
            for arch in archives {
                window.open_archive_path(arch);
            }
            window.restore();
            return self.tell_missing(&missing, Some(&window));
        }
        let mut places = places.into_iter();
        let window = if let Some((place, select)) = places.next() {
            let window = self.open_window(Vec::new(), started);
            // the first place replaces Home in the new window's tab; each further one is a tab of its own
            if let Some(tab) = window.tab() {
                tab.navigate_selecting(place, select);
            }
            Some(window)
        } else if !images.is_empty() || !archives.is_empty() {
            Some(self.open_window(Vec::new(), started))
        } else {
            None
        };
        if let Some(window) = &window {
            for (place, select) in places {
                window.show_place(place, select);
            }
            for img in images {
                window.mount_and_open_image(img);
            }
            for arch in archives {
                window.open_archive_path(arch);
            }
        }
        self.tell_missing(&missing, window.as_ref())
    }

    /// Tell what is not there, over `window` (the one just opened, if any): never a silent other folder.
    fn tell_missing(&self, missing: &[gio::File], window: Option<&Rc<Window>>) -> Result<(), String> {
        if missing.is_empty() {
            return Ok(());
        }
        let message = cannot_find(missing);
        let title = crate::strings::APP_NAME;
        // one message at a time, as Files' dialogs: the next is said in the one on screen, not piled on it
        if !self.told.borrow().as_ref().is_some_and(|told| told.say(&message)) {
            let told = if let Some(window) = window {
                crate::dialogs::message_over(window.window.upcast_ref(), title, &message)
            } else {
                crate::dialogs::tell_alone(&self.app, self.services.palette.get(), title, &message)
            };
            self.told.replace(Some(told));
        }
        Err(message)
    }

    /// `FileManager1`'s `ShowItems` / `ShowFolders`: in the open window (as a new tab, WIN-03), else a new window. An
    /// item that is gone is told over its folder; a folder that is gone is told, and nothing else is shown for it.
    fn show(&self, uris: &[String], select_items: bool) -> Result<(), String> {
        let mut places = Vec::new();
        let (mut told, mut gone) = (Vec::new(), false);
        for uri in uris {
            let file = gio::File::for_uri(uri);
            match target_of(&file) {
                Target::Item(place, uri) => places.push((place, vec![uri])),
                Target::Folder(place) => match file.parent().filter(|_| select_items) {
                    Some(parent) => places.push((Place::Folder(parent.uri().to_string()), vec![uri.clone()])),
                    None => places.push((place, Vec::new())),
                },
                Target::Missing(folder) => {
                    match folder.filter(|_| select_items) {
                        Some(folder) => places.push((folder, Vec::new())),
                        None => gone = true,
                    }
                    told.push(file);
                }
            }
        }
        let window = (!places.is_empty()).then(|| {
            let window = self.windows.borrow().last().cloned();
            window.unwrap_or_else(|| self.open_window(vec![Place::Home], None))
        });
        if let Some(window) = &window {
            for (place, select) in places {
                window.show_place(place, select);
            }
            if window.is_minimised() {
                window.restore();
            }
            window.window.present();
        }
        let result = self.tell_missing(&told, window.as_ref());
        // the caller is told of an error only when a place could not be shown at all (a caller told one opens the
        // item's folder by itself)
        if gone { result } else { Ok(()) }
    }

    fn show_properties(&self, uris: &[String]) -> Result<(), String> {
        let (mut items, mut missing) = (Vec::new(), Vec::new());
        for uri in uris {
            let file = gio::File::for_uri(uri);
            match neodesk_explorer_core::listing::item_at(&file) {
                Ok(item) => items.push(Rc::new(item)),
                Err(_) => missing.push(file),
            }
        }
        let window = self.windows.borrow().last().cloned();
        let window = if items.is_empty() {
            window
        } else {
            let window = window.unwrap_or_else(|| self.open_window(Vec::new(), None));
            crate::properties::show_items(window.window.upcast_ref(), &self.services, &items);
            Some(window)
        };
        self.tell_missing(&missing, window.as_ref())
    }

    /// The figures `stats` reports: how long Super+E took to draw a window, a listing and a search took to show, and
    /// how many tiles the shown Grids have made.
    #[must_use]
    pub fn stats(&self) -> Value {
        let mut ordered: Vec<f64> = self.openings.borrow().iter().copied().collect();
        ordered.sort_by(f64::total_cmp);
        let n = ordered.len();
        let openings = if n == 0 {
            json!({"count": 0})
        } else {
            json!({
                "count": n,
                "median_ms": ordered[n / 2],
                "p95_ms": ordered[(n - 1).min(n * P95 / PERCENT)],
                "worst_ms": ordered[n - 1],
            })
        };
        let timings = self.services.timings.get();
        let shown =
            |s: crate::services::Shown| json!({"first_ms": s.first_ms, "complete_ms": s.complete_ms, "items": s.items});
        let grid_tiles: usize = self.windows.borrow().iter().filter_map(|w| w.tab()).map(|t| t.grid_tiles()).sum();
        json!({
            "openings": openings,
            "listing": shown(timings.listing),
            "search": shown(timings.search),
            "grid_tiles": grid_tiles,
            "orphaned_focus": self.services.orphaned_focus.get(),
        })
    }

    /// The socket's requests.
    pub fn handlers(self: &Rc<Self>) -> HashMap<String, Handler> {
        let mut handlers: HashMap<String, Handler> = HashMap::new();
        handlers.insert("ping".to_owned(), Box::new(|_| Ok(json!({"ok": true}))));
        let weak = Rc::downgrade(self);
        handlers.insert(
            "open".to_owned(),
            Box::new(move |args: &Map<String, Value>| {
                let explorer = weak.upgrade().ok_or_else(|| "File Explorer is closing".to_owned())?;
                let paths: Vec<String> = match args.get("paths") {
                    None => Vec::new(),
                    Some(Value::Array(items)) => items
                        .iter()
                        .map(|v| v.as_str().map(str::to_owned).ok_or_else(|| "paths must be strings".to_owned()))
                        .collect::<Result<_, _>>()?,
                    Some(_) => return Err("paths must be a list".to_owned()),
                };
                let started = match args.get("started") {
                    Some(Value::Number(n)) => n.as_f64(),
                    _ => None,
                };
                explorer.open(&paths, started).map(|()| json!({"opened": true}))
            }),
        );
        handlers.insert(
            "boxes".to_owned(),
            Box::new(|args: &Map<String, Value>| {
                let skip = args.get("skip").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                Ok(crate::boxes::page(skip))
            }),
        );
        handlers.insert("menus".to_owned(), Box::new(|_| Ok(crate::boxes::menus())));
        handlers.insert(
            "drag".to_owned(),
            Box::new(|_| {
                Ok(crate::dnd::under_way().map_or_else(
                    || json!({"dragging": false}),
                    |(caption, action)| json!({"dragging": true, "caption": caption, "action": action_name(action)}),
                ))
            }),
        );
        let weak = Rc::downgrade(self);
        handlers.insert(
            "stats".to_owned(),
            Box::new(move |_| weak.upgrade().map(|e| e.stats()).ok_or_else(|| "File Explorer is closing".to_owned())),
        );
        handlers
    }

    /// The GTK application owning explorer windows and chooser dialogs.
    #[must_use]
    pub fn application(&self) -> &gtk::Application {
        &self.app
    }

    /// Shared File Explorer services (bookmarks, drives, theme palette, config).
    #[must_use]
    pub fn services(&self) -> &Rc<Services> {
        &self.services
    }

    /// Own `org.freedesktop.impl.portal.desktop.neodesk` on the session bus for `FileChooser`.
    pub fn serve_file_chooser(self: &Rc<Self>) -> Option<gio::OwnerId> {
        crate::portal::serve(self)
    }

    /// Own `org.freedesktop.FileManager1` on the session bus (taking it over from a file manager that allows it).
    pub fn serve_file_manager(self: &Rc<Self>) -> Option<gio::OwnerId> {
        let node = gio::DBusNodeInfo::for_xml(FILE_MANAGER_XML).ok()?;
        let interface = node.lookup_interface(FILE_MANAGER)?;
        let weak = Rc::downgrade(self);
        let registered: Rc<RefCell<Option<gio::RegistrationId>>> = Rc::default();
        let keep = Rc::clone(&registered);
        let id = gio::bus_own_name(
            gio::BusType::Session,
            FILE_MANAGER,
            gio::BusNameOwnerFlags::ALLOW_REPLACEMENT | gio::BusNameOwnerFlags::REPLACE,
            move |connection, _| {
                let weak = weak.clone();
                let result = connection
                    .register_object(FILE_MANAGER_PATH, &interface)
                    .method_call(move |_, _, _, _, method, parameters, invocation| {
                        let Some(explorer) = weak.upgrade() else { return };
                        let Some((uris, _startup)) = parameters.get::<(Vec<String>, String)>() else {
                            invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (as, s)");
                            return;
                        };
                        let shown = match method {
                            "ShowFolders" => explorer.show(&uris, false),
                            "ShowItems" => explorer.show(&uris, true),
                            "ShowItemProperties" => explorer.show_properties(&uris),
                            _ => {
                                invocation.return_error(gio::IOErrorEnum::NotSupported, "no such method");
                                return;
                            }
                        };
                        match shown {
                            Ok(()) => invocation.return_value(None),
                            Err(why) => invocation.return_error(gio::IOErrorEnum::NotFound, &why),
                        }
                    })
                    .build();
                if let Ok(id) = result {
                    keep.replace(Some(id));
                }
            },
            |_, _| {},
            |_, _| {}, // lost to another file manager: the socket and Super+E still work
        );
        drop(registered);
        Some(id)
    }
}

/// A drag action's name for the socket ("none" when the place under the pointer took none).
fn action_name(action: gtk::gdk::DragAction) -> &'static str {
    if action.contains(gtk::gdk::DragAction::MOVE) {
        "move"
    } else if action.contains(gtk::gdk::DragAction::COPY) {
        "copy"
    } else if action.contains(gtk::gdk::DragAction::LINK) {
        "link"
    } else {
        "none"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_shown_selected_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let of = |path: &std::path::Path| target_of(&file_of(&path.to_string_lossy()));
        let file = dir.path().join("a.txt");
        let uri = gio::File::for_path(&file).uri().to_string();
        assert_eq!(of(&file), Target::Item(Place::path(dir.path()), uri));
        assert_eq!(of(dir.path()), Target::Folder(Place::path(dir.path())));
        assert_eq!(target_of(&file_of("trash:///")), Target::Folder(Place::Folder("trash:///".to_owned())));
    }

    #[test]
    fn what_is_not_there_is_never_another_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        std::os::unix::fs::symlink("nowhere", dir.path().join("link")).unwrap();
        let of = |name: &str| target_of(&gio::File::for_path(dir.path().join(name)));
        assert_eq!(of("gone"), Target::Missing(Some(Place::path(dir.path()))));
        assert_eq!(of("gone/deeper"), Target::Missing(None));
        assert_eq!(of("a.txt/inside"), Target::Missing(None), "a file is no folder");
        assert!(matches!(of("link"), Target::Item(..)), "a broken link is an item of its folder");
        let told = cannot_find(&[gio::File::for_path("/no/such place")]);
        assert_eq!(told, "File Explorer can't find '/no/such place'. Check the spelling and try again.");
    }
}
