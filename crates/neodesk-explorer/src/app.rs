// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The resident File Explorer process (WIN-03, WIN-10, Q18): one process for every window, kept running like
//! `explorer.exe` with nothing shown when no window is open. Keys reach it through its socket
//! (`neodesk explorer [PATH…]`, Super+E and Super+F: `open`), other apps through `org.freedesktop.FileManager1`
//! (`ShowFolders`, `ShowItems`, `ShowItemProperties`: the launcher's Ctrl+Enter, the viewer's "show in folder",
//! `xdg-open` on a folder through the desktop entry). Each opening is timed from the key's process start to the
//! window's first frame (AC-FILES-1-1), and `stats` reports it.

use std::cell::RefCell;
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
    me: RefCell<Weak<Explorer>>,
}

impl Owner for Explorer {
    fn new_window(&self, places: Vec<Place>) {
        self.open_window(places, None);
    }
}

/// What a path or URI given to File Explorer means: a folder to show, or an item to show selected in its folder.
fn place_of(target: &str) -> (Place, Vec<String>) {
    let file = if target.contains("://") || target.starts_with("trash:") {
        gio::File::for_uri(target)
    } else {
        gio::File::for_path(target)
    };
    let is_dir =
        file.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) == gio::FileType::Directory;
    if is_dir || file.parent().is_none() {
        return (Place::Folder(file.uri().to_string()), Vec::new());
    }
    let parent = file.parent().map_or_else(|| file.uri().to_string(), |p| p.uri().to_string());
    (Place::Folder(parent), vec![file.uri().to_string()])
}

impl Explorer {
    /// The process's state.
    pub fn new(app: &gtk::Application, services: Rc<Services>) -> Rc<Self> {
        let explorer = Rc::new(Self {
            app: app.clone(),
            services,
            windows: RefCell::default(),
            openings: RefCell::default(),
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
        let weak = self.me.borrow().clone();
        let closing = Rc::downgrade(&window);
        window.window.connect_close_request(move |_| {
            if let (Some(explorer), Some(window)) = (weak.upgrade(), closing.upgrade()) {
                explorer.windows.borrow_mut().retain(|w| !Rc::ptr_eq(w, &window));
            }
            glib::Propagation::Proceed
        });
        self.windows.borrow_mut().push(Rc::clone(&window));
        self.time_first_frame(&window.window, started);
        window.window.present();
        // a problem met while starting (a garbled state file) is told once, never fatal (AC-FILES-1-11)
        let problems: Vec<String> = self.services.problems.borrow_mut().drain(..).collect();
        if !problems.is_empty() {
            crate::dialogs::tell(window.window.upcast_ref(), crate::strings::APP_NAME, &problems.join("\n"));
        }
        window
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
    pub fn open(&self, targets: &[String], started: Option<f64>) {
        if targets.is_empty() {
            let minimised = self.windows.borrow().iter().find(|w| w.is_minimised()).cloned();
            if let Some(window) = minimised {
                window.restore();
                return;
            }
            self.open_window(Vec::new(), started);
            return;
        }
        let mut places = Vec::new();
        let mut selections = Vec::new();
        for target in targets {
            let (place, select) = place_of(target);
            places.push(place);
            selections.push(select);
        }
        let window = self.open_window(Vec::new(), started);
        // the first place replaces Home in the new window's tab; each further one is a tab of its own
        if let Some(tab) = window.tab() {
            tab.navigate_selecting(places[0].clone(), selections[0].clone());
        }
        for (place, select) in places.into_iter().zip(selections).skip(1) {
            window.show_place(place, select);
        }
    }

    /// `FileManager1`'s `ShowItems` / `ShowFolders`: in the open window (as a new tab, WIN-03), else a new window.
    fn show(&self, uris: &[String], select_items: bool) {
        let window = self.windows.borrow().last().cloned();
        let window = window.unwrap_or_else(|| self.open_window(vec![Place::Home], None));
        for uri in uris {
            if select_items {
                let file = gio::File::for_uri(uri);
                let parent = file.parent().map_or_else(|| uri.clone(), |p| p.uri().to_string());
                window.show_place(Place::Folder(parent), vec![uri.clone()]);
            } else {
                window.show_place(Place::Folder(uri.clone()), Vec::new());
            }
        }
        if window.is_minimised() {
            window.restore();
        }
        window.window.present();
    }

    fn show_properties(&self, uris: &[String]) {
        let window = self.windows.borrow().last().cloned().unwrap_or_else(|| self.open_window(Vec::new(), None));
        let items: Vec<Rc<neodesk_explorer_core::item::Item>> = uris
            .iter()
            .filter_map(|u| neodesk_explorer_core::listing::item_at(&gio::File::for_uri(u)).ok())
            .map(Rc::new)
            .collect();
        if !items.is_empty() {
            crate::properties::show_items(window.window.upcast_ref(), &items);
        }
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
                explorer.open(&paths, started);
                Ok(json!({"opened": true}))
            }),
        );
        let weak = Rc::downgrade(self);
        handlers.insert(
            "stats".to_owned(),
            Box::new(move |_| weak.upgrade().map(|e| e.stats()).ok_or_else(|| "File Explorer is closing".to_owned())),
        );
        handlers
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
                        match method {
                            "ShowFolders" => explorer.show(&uris, false),
                            "ShowItems" => explorer.show(&uris, true),
                            "ShowItemProperties" => explorer.show_properties(&uris),
                            _ => {
                                invocation.return_error(gio::IOErrorEnum::NotSupported, "no such method");
                                return;
                            }
                        }
                        invocation.return_value(None);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_shown_selected_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let (place, select) = place_of(&dir.path().join("a.txt").to_string_lossy());
        assert_eq!(place, Place::path(dir.path()));
        assert_eq!(select, vec![gio::File::for_path(dir.path().join("a.txt")).uri().to_string()]);
        let (place, select) = place_of(&dir.path().to_string_lossy());
        assert_eq!((place, select), (Place::path(dir.path()), Vec::new()));
        assert_eq!(place_of("trash:///").0, Place::Folder("trash:///".to_owned()));
    }
}
