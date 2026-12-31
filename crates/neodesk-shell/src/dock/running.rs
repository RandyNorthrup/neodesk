// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The open apps on the dock (owner, 2026-11-29): which tiles the arc shows, in which order, and what a click does.
//!
//! The pinned apps always have their tiles. Every other app with a window open has a tile too, for as long as it is
//! open (as on the Windows taskbar), and every app with a window, pinned or not, carries the running badge. A window
//! counts while it is minimised (it waits in the dock), so a minimised app keeps its tile and its badge.
//!
//! Where they go: the pinned apps keep their places around All applications at the apex, as before (the first half
//! on the left). The other open apps take the arc's ends, newest farthest out, each on the side with fewer tiles
//! (the left on a tie), so the arc stays balanced and a pinned app never crosses the apex when an app opens or closes.
//! Each keeps its side while it stays open.
//!
//! The arc holds at most [`MAX_PINS`] tiles besides All applications. The pinned apps come first and the other open
//! apps fill what is left, those with a minimised window first (the dock is the only way back to them), then the most
//! recently used. If the minimised apps alone need more room than is left, the last pinned apps give way: a pinned
//! app stays starred in All applications, while a minimised one would have no way back.
//!
//! A click: an app with no window starts; otherwise its most recently used window comes forward, a minimised one back
//! onto the workspace shown now, an open one focused where it is.

use std::collections::HashMap;
use std::hash::BuildHasher;

use neodesk_core::compositor::{Window, is_hidden_away, is_minimised};
use neodesk_core::desktop_entries::{App, WindowApp};

use super::layout::MAX_PINS;
use crate::switcher::model::lookup;

/// An app on the arc.
#[derive(Debug, Clone, PartialEq)]
pub struct DockApp {
    /// The app (one without a desktop entry has its window's class as its id, its name and icon as the switcher
    /// shows them, and nothing to start).
    pub app: App,
    /// Whether it is pinned.
    pub pinned: bool,
    /// Its windows, most recently used first.
    pub windows: Vec<Window>,
}

impl DockApp {
    /// Whether it has a window (the running badge).
    #[must_use]
    pub fn running(&self) -> bool {
        !self.windows.is_empty()
    }

    /// Whether every window it has is minimised.
    #[must_use]
    pub fn minimised(&self) -> bool {
        self.running() && self.windows.iter().all(is_minimised)
    }
}

/// What a click on an app's tile does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Click {
    /// Start the app: it has no window.
    Launch,
    /// Give this open window the keyboard where it is.
    Focus(Window),
    /// Bring this minimised window back onto the workspace shown now, with the keyboard.
    Restore(Window),
}

/// What a click on the tile of an app with `windows` (most recently used first) does.
#[must_use]
pub fn click(windows: &[Window]) -> Click {
    match windows.first() {
        None => Click::Launch,
        Some(window) if is_minimised(window) => Click::Restore(window.clone()),
        Some(window) => Click::Focus(window.clone()),
    }
}

/// The app `window` belongs to: the installed app its desktop entry names, else that entry as it is (one hidden from
/// menus), else an app named after the window as the switcher names it, with its class as its id.
#[must_use]
pub fn app_of<S: BuildHasher>(window: &Window, installed: &[App], by_class: &HashMap<String, WindowApp, S>) -> App {
    let found = lookup(by_class, window);
    if let Some(app) = installed.iter().find(|a| !found.id.is_empty() && a.id == found.id) {
        return app.clone();
    }
    let class = if window.wm_class.is_empty() { &window.initial_class } else { &window.wm_class };
    let id = if found.id.is_empty() { class.to_lowercase() } else { found.id };
    App {
        id,
        name: found.name,
        generic: String::new(),
        description: String::new(),
        keywords: Vec::new(),
        executable: String::new(),
        categories: Vec::new(),
        filename: String::new(),
        icon: found.icon,
    }
}

/// The arc's apps, left to right (the first half, rounded up, left of All applications, as [`super::layout::arc`]
/// places them), for `pinned` apps and the open `windows` (most recently used first); `app_of` names a window's app.
///
/// `order` is the open, unpinned apps' ids in the order they took their places (the dock keeps it between calls); it
/// is brought up to date: apps that closed or were pinned leave it, new ones join at its end.
#[must_use]
pub fn arrange(
    pinned: &[App],
    windows: &[Window],
    order: &mut Vec<String>,
    app_of: impl Fn(&Window) -> App,
) -> Vec<DockApp> {
    // Every app with a window, by its most recently used one, with its windows in that order too.
    let mut open: Vec<DockApp> = Vec::new();
    for window in windows.iter().filter(|w| !is_hidden_away(w)) {
        let app = app_of(window);
        match open.iter_mut().find(|o| o.app.id == app.id) {
            Some(found) => found.windows.push(window.clone()),
            None => open.push(DockApp { app, pinned: false, windows: vec![window.clone()] }),
        }
    }
    let windows_of = |id: &str| open.iter().find(|o| o.app.id == id).map_or_default(|o| o.windows.clone());
    let mut pins: Vec<DockApp> = pinned
        .iter()
        .take(MAX_PINS)
        .map(|app| DockApp { app: app.clone(), pinned: true, windows: windows_of(&app.id) })
        .collect();
    let mut others: Vec<DockApp> = open.iter().filter(|o| !pinned.iter().any(|p| p.id == o.app.id)).cloned().collect();
    order.retain(|id| others.iter().any(|o| o.app.id == *id));
    for other in &others {
        if !order.contains(&other.app.id) {
            order.push(other.app.id.clone());
        }
    }
    // Who gets a place: minimised apps first, then the most recently used (the order of `others` now).
    others.sort_by_key(|o| !o.minimised()); // stable: the most recently used first within each
    let minimised = others.iter().filter(|o| o.minimised()).count();
    pins.truncate(MAX_PINS.saturating_sub(minimised));
    others.truncate(MAX_PINS - pins.len());
    others.sort_by_key(|o| order.iter().position(|id| *id == o.app.id));
    // The pinned apps around the apex; the others at the ends, each on the side with fewer.
    let right_pins = pins.split_off(pins.len().div_ceil(2));
    let (mut left, mut right) = (pins, right_pins);
    for other in others {
        if left.len() <= right.len() {
            left.insert(0, other);
        } else {
            right.push(other);
        }
    }
    left.extend(right);
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str) -> App {
        App {
            id: id.to_owned(),
            name: id.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            executable: String::new(),
            categories: Vec::new(),
            filename: format!("/apps/{id}"),
            icon: None,
        }
    }

    /// A window of class `class` (its app's id) at `address` on `workspace`.
    fn window(address: &str, class: &str, workspace: &str) -> Window {
        Window {
            address: address.to_owned(),
            stable_id: String::new(),
            wm_class: class.to_owned(),
            initial_class: class.to_owned(),
            title: format!("{class} window"),
            workspace: workspace.to_owned(),
            blocked: false,
        }
    }

    const MINIMISED: &str = neodesk_core::compositor::MINIMISED_WORKSPACE;

    fn by_class(window: &Window) -> App {
        app(&window.wm_class)
    }

    fn ids(apps: &[DockApp]) -> Vec<&str> {
        apps.iter().map(|a| a.app.id.as_str()).collect()
    }

    fn pins(names: &[&str]) -> Vec<App> {
        names.iter().map(|n| app(n)).collect()
    }

    #[test]
    fn pinned_apps_always_show_and_open_ones_carry_their_windows() {
        let windows = [window("0x1", "b", "1"), window("0x2", "a", "2"), window("0x3", "b", MINIMISED)];
        let arranged = arrange(&pins(&["a", "b", "c"]), &windows, &mut Vec::new(), by_class);
        assert_eq!(ids(&arranged), ["a", "b", "c"], "the pinned apps alone, in their order");
        assert!(arranged.iter().all(|a| a.pinned));
        let running: Vec<bool> = arranged.iter().map(DockApp::running).collect();
        assert_eq!(running, [true, true, false], "the badge goes to the apps with a window");
        assert_eq!(arranged[1].windows, [windows[0].clone(), windows[2].clone()], "most recently used first");
        assert!(!arranged[1].minimised(), "one of its windows is open");
    }

    #[test]
    fn a_window_kept_on_a_special_workspace_is_shown_nowhere() {
        // Hidden scratchpad workspaces are shown as open nowhere.
        let windows = [
            window("0x1", "scratch", "special:scratch"),
            window("0x2", "a", "1"),
            window("0x3", "pinned", "special:x"),
        ];
        let arranged = arrange(&pins(&["pinned"]), &windows, &mut Vec::new(), by_class);
        assert_eq!(ids(&arranged), ["pinned", "a"], "no tile for the overlay");
        assert!(arranged[0].windows.is_empty(), "nor a running badge on a pin whose only window is hidden away");
    }

    #[test]
    fn open_apps_take_the_ends_newest_farthest_out_and_pins_never_cross_the_apex() {
        let pinned = pins(&["p1", "p2", "p3", "p4"]);
        let mut order = Vec::new();
        let x = [window("0x1", "x", "1")];
        assert_eq!(ids(&arrange(&pinned, &x, &mut order, by_class)), ["x", "p1", "p2", "p3", "p4"], "a tie: left");
        let xy = [window("0x2", "y", "1"), window("0x1", "x", "1")];
        let arranged = arrange(&pinned, &xy, &mut order, by_class);
        assert_eq!(ids(&arranged), ["x", "p1", "p2", "p3", "p4", "y"], "x keeps its place; y on the shorter side");
        assert!(!arranged[0].pinned && !arranged[5].pinned);
        let xyz = [window("0x3", "z", "1"), window("0x1", "x", "1"), window("0x2", "y", "1")];
        let arranged = arrange(&pinned, &xyz, &mut order, by_class);
        assert_eq!(ids(&arranged), ["z", "x", "p1", "p2", "p3", "p4", "y"], "the newest farthest out");
        assert_eq!(order, ["x", "y", "z"]);
        // the apex sits after the first half (rounded up): p2 | p3 stay split around it
        assert_eq!(arranged.len().div_ceil(2), 4);
        let odd = arrange(&pins(&["p1", "p2", "p3"]), &x, &mut Vec::new(), by_class);
        assert_eq!(ids(&odd), ["p1", "p2", "p3", "x"], "an odd number of pins: the right is shorter");
    }

    #[test]
    fn an_app_that_closes_or_is_pinned_leaves_its_place() {
        let mut order = Vec::new();
        let both = [window("0x1", "x", "1"), window("0x2", "y", "1")];
        assert_eq!(ids(&arrange(&[], &both, &mut order, by_class)), ["x", "y"]);
        assert_eq!(ids(&arrange(&[], &both[1..], &mut order, by_class)), ["y"], "x closed");
        assert_eq!(order, ["y"]);
        let pinned = arrange(&pins(&["y"]), &both[1..], &mut order, by_class);
        assert_eq!(ids(&pinned), ["y"]);
        assert!(pinned[0].pinned, "pinned now: one tile, the pinned one");
        assert_eq!(order, Vec::<String>::new(), "a pinned app has no place among the others");
    }

    #[test]
    fn the_arc_holds_sixteen_with_minimised_apps_first_and_pins_giving_way_only_to_them() {
        let names: Vec<String> = (0..MAX_PINS).map(|i| format!("p{i:02}")).collect();
        let pinned: Vec<App> = names.iter().map(|n| app(n)).collect();
        let open = [window("0x1", "busy", "1"), window("0x2", "hidden", MINIMISED)];
        let arranged = arrange(&pinned, &open, &mut Vec::new(), by_class);
        assert_eq!(arranged.len(), MAX_PINS);
        assert!(ids(&arranged).contains(&"hidden"), "a minimised app keeps a way back");
        assert!(!ids(&arranged).contains(&"busy"), "an open one waits for room (it is on screen)");
        assert!(!ids(&arranged).contains(&"p15"), "the last pin gave way");
        let few = arrange(&pinned[..14], &open, &mut Vec::new(), by_class);
        assert_eq!(few.iter().filter(|a| a.pinned).count(), 14, "with room, no pin gives way");
        assert_eq!(few.len(), MAX_PINS);
        let crowd: Vec<Window> = (0..20).map(|i| window(&format!("0x{i:x}"), &format!("o{i:02}"), "1")).collect();
        let arranged = arrange(&pinned[..12], &crowd, &mut Vec::new(), by_class);
        assert_eq!(arranged.len(), MAX_PINS);
        let others: Vec<&str> = arranged.iter().filter(|a| !a.pinned).map(|a| a.app.id.as_str()).collect();
        assert_eq!(others.len(), 4);
        assert!(others.iter().all(|id| ["o00", "o01", "o02", "o03"].contains(id)), "the most recently used");
    }

    #[test]
    fn a_click_starts_focuses_or_restores_the_most_recently_used_window() {
        assert_eq!(click(&[]), Click::Launch);
        let open = window("0x1", "a", "2");
        let hidden = window("0x2", "a", MINIMISED);
        assert_eq!(click(&[open.clone(), hidden.clone()]), Click::Focus(open.clone()));
        assert_eq!(click(&[hidden.clone(), open]), Click::Restore(hidden));
    }

    #[test]
    fn a_window_is_named_after_its_installed_app_its_entry_or_its_class() {
        let installed = [App { name: "Files".to_owned(), ..app("org.gnome.Nautilus.desktop") }];
        let entry = |id: &str, name: &str| WindowApp { id: id.to_owned(), name: name.to_owned(), icon: None };
        let classes = HashMap::from([
            ("nautilus".to_owned(), entry("org.gnome.Nautilus.desktop", "Files")),
            ("notesapp".to_owned(), entry("org.example.notes.desktop", "Notes")),
        ]);
        let named = |class: &str| app_of(&window("0x1", class, "1"), &installed, &classes);
        assert_eq!(named("nautilus"), installed[0], "the installed app, to start and pin");
        let hidden = named("NotesApp");
        assert_eq!((hidden.id.as_str(), hidden.name.as_str()), ("org.example.notes.desktop", "Notes"));
        assert!(hidden.filename.is_empty(), "nothing to start");
        let unknown = named("Some-Tool");
        assert_eq!((unknown.id.as_str(), unknown.name.as_str()), ("some-tool", "Some-Tool"));
    }
}
