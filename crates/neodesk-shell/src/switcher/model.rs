// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What the window switcher shows and how it is laid out, without GTK (`neodesk.switcher.model`, recreated from
//! desktop-menus).
//!
//! The windows come from the compositor, most recently focused first; each is labelled with its app's name and icon
//! from the desktop entries, its title and the workspace it is on. The views' sizes are worked out here from the area
//! they get and what their cards add around a thumbnail, so the views fit the screen without scrolling until there
//! are too many windows; the arrow keys move through the grid as it is drawn (rows centred).

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::path::Path;

use neodesk_core::compositor::{Monitor, Window, is_hidden_away, is_minimised};
use neodesk_core::desktop_entries::WindowApp;

/// Between cards and rows.
pub const GAP: f64 = 18.0;
/// Left, right and bottom of the views.
pub const SIDE_MARGIN: f64 = 64.0;
/// Above the title.
pub const TOP_MARGIN: f64 = 48.0;
/// Between the header and the view.
pub const HEADER_GAP: f64 = 24.0;
const MAX_COLUMNS: i64 = 8;
/// One grid thumbnail is at most this share of the screen width.
pub const MAX_SCREEN_FRACTION: f64 = 0.5;
/// Logical px; below that the grid scrolls instead.
pub const MIN_THUMB_WIDTH: f64 = 140.0;
/// The list's width.
pub const LIST_WIDTH: f64 = 820.0;
const LIST_THUMB_WIDTH: f64 = 168.0;
const LIST_MIN_THUMB_WIDTH: f64 = 64.0;
/// Between list rows.
pub const LIST_SPACING: f64 = 4.0;
/// The gallery's preview is at most this share of the screen width.
pub const GALLERY_MAX_FRACTION: f64 = 0.72;
const STRIP_THUMB_WIDTH: f64 = 150.0;
const STRIP_MIN_THUMB_WIDTH: f64 = 64.0;
/// Between filmstrip items.
pub const STRIP_SPACING: f64 = 12.0;
/// When the compositor reports no output.
pub const FALLBACK_SCREEN: (f64, f64, f64) = (1280.0, 800.0, 1.0);
const FALLBACK_ASPECT: f64 = 10.0 / 16.0;
const SPECIAL_PREFIX: &str = "special:";
const FALLBACK_APP_NAME: &str = "Window";
/// Sites opened "as a window" from these browsers have a class of their own; they show the browser's icon.
const SITE_WINDOW_PREFIXES: [(&str, &str); 2] = [("chrome-", "google-chrome"), ("brave-", "brave-browser")];
const VIEW_FILE: &str = "switcher-view";
const TIE_MARGIN_PX: f64 = 1.0; // a column count must give thumbnails this much wider to beat one with fewer columns

/// The switcher's three views (the toggle in its header, or Ctrl+1/2/3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum View {
    /// Every window as a card.
    Grid,
    /// One row per window.
    List,
    /// A large preview over a filmstrip.
    Gallery,
}

/// Every view, in the toggle's order.
pub const VIEWS: [View; 3] = [View::Grid, View::List, View::Gallery];

impl View {
    /// Its name in requests and in the remembered file.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            View::Grid => "grid",
            View::List => "list",
            View::Gallery => "gallery",
        }
    }

    /// The view called `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        VIEWS.into_iter().find(|v| v.name() == name)
    }
}

/// One window as the views show it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The compositor's window.
    pub window: Window,
    /// Its app's name.
    pub app_name: String,
    /// Its app's icon.
    pub icon: Option<gio::Icon>,
    /// The badge's text (a special workspace without its prefix).
    pub workspace: String,
    /// Whether it is on a special workspace (a scratchpad).
    pub special: bool,
    /// What typed words are matched against.
    pub search: String,
}

/// The badge text of workspace `name` and whether it is a special one (a scratchpad).
#[must_use]
pub fn workspace_label(name: &str) -> (String, bool) {
    match name.strip_prefix(SPECIAL_PREFIX) {
        Some(rest) => (rest.to_owned(), true),
        None => (name.to_owned(), false),
    }
}

/// The app `window` belongs to: its class matched against the desktop entries' keys, all lowercase.
#[must_use]
pub fn lookup<S: BuildHasher>(apps: &HashMap<String, WindowApp, S>, window: &Window) -> WindowApp {
    let class = if window.wm_class.is_empty() { &window.initial_class } else { &window.wm_class };
    if let Some(found) = apps.get(&class.to_lowercase()) {
        return found.clone();
    }
    for (prefix, browser) in SITE_WINDOW_PREFIXES {
        if class.starts_with(prefix)
            && let Some(app) = apps.get(browser)
        {
            let name = if window.title.is_empty() { class.clone() } else { window.title.clone() };
            return WindowApp { id: String::new(), name, icon: app.icon.clone() };
        }
    }
    let name = if class.is_empty() { FALLBACK_APP_NAME.to_owned() } else { class.clone() };
    WindowApp { id: String::new(), name, icon: None }
}

/// `window` labelled for the views.
#[must_use]
pub fn entry_of<S: BuildHasher>(window: &Window, apps: &HashMap<String, WindowApp, S>) -> Entry {
    let app = lookup(apps, window);
    let (workspace, special) = workspace_label(&window.workspace);
    let search = format!("{} {} {} {workspace}", app.name, window.wm_class, window.title).to_lowercase();
    Entry { window: window.clone(), app_name: app.name, icon: app.icon, workspace, special, search }
}

/// The windows the switcher shows, labelled, in the compositor's order: every window but the minimised ones, which
/// wait in the dock (owner, 2026-11-29; choosing one opened the hidden workspace they wait on), and those kept on a
/// special workspace, which are shown as open nowhere (the owner's Super+G overlay).
#[must_use]
pub fn entries_of<S: BuildHasher>(windows: &[Window], apps: &HashMap<String, WindowApp, S>) -> Vec<Entry> {
    windows.iter().filter(|w| !is_minimised(w) && !is_hidden_away(w)).map(|w| entry_of(w, apps)).collect()
}

/// The window you were on before (the second most recent), so opening and pressing Enter switches back.
#[must_use]
pub fn initial_selection(entries: &[Entry]) -> Option<usize> {
    match entries.len() {
        0 => None,
        1 => Some(0),
        _ => Some(1),
    }
}

/// The entries that contain every typed word (their indices).
#[must_use]
pub fn matching(entries: &[Entry], text: &str) -> Vec<usize> {
    let lowered = text.to_lowercase();
    let words: Vec<&str> = lowered.split_whitespace().collect();
    entries.iter().enumerate().filter(|(_, e)| words.iter().all(|w| e.search.contains(w))).map(|(i, _)| i).collect()
}

/// (width, height, scale) of the output in logical pixels, turned when it is rotated.
#[must_use]
#[allow(clippy::cast_precision_loss)] // pixel sizes
pub fn screen_of(monitor: Option<&Monitor>) -> (f64, f64, f64) {
    let Some(monitor) = monitor else { return FALLBACK_SCREEN };
    let scale = if monitor.scale == 0.0 { 1.0 } else { monitor.scale };
    let (width, height) = (monitor.mode.width as f64 / scale, monitor.mode.height as f64 / scale);
    if monitor.transform % 2 == 0 { (width, height, scale) } else { (height, width, scale) }
}

/// Height over width of a thumbnail: the screen's proportions.
#[must_use]
pub fn aspect_of(width: f64, height: f64) -> f64 {
    if width == 0.0 { FALLBACK_ASPECT } else { height / width }
}

/// The space the views get, and the thumbnails' proportions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
    /// Height over width of a thumbnail.
    pub aspect: f64,
}

/// (width, height) a card adds around its thumbnail.
pub type Chrome = (f64, f64);

#[allow(clippy::cast_possible_truncation)] // sizes in logical pixels
fn floor(value: f64) -> i64 {
    value.floor() as i64
}

/// (columns, thumbnail width, thumbnail height) for `count` cards.
///
/// Tries every column count and keeps the one that gives the biggest thumbnails that still fit, so a few windows get
/// large thumbnails and many windows get a denser grid. Only when even [`MIN_THUMB_WIDTH`] does not fit does it
/// overflow (and scroll). `max_w` keeps a single thumbnail from filling the screen.
#[must_use]
#[allow(clippy::cast_precision_loss)] // counts
pub fn grid(count: usize, area: Area, chrome: Chrome, max_w: f64) -> (i64, i64, i64) {
    let count = i64::try_from(count.max(1)).unwrap_or(i64::MAX);
    let (chrome_w, chrome_h) = chrome;
    let thumb_width = |columns: i64| {
        let rows = (count + columns - 1) / columns;
        let by_width = (area.width - (columns - 1) as f64 * GAP) / columns as f64 - chrome_w;
        let by_height = ((area.height - (rows - 1) as f64 * GAP) / rows as f64 - chrome_h) / area.aspect;
        by_width.min(by_height).min(max_w)
    };
    let mut best = (1, thumb_width(1));
    for columns in 2..=count.min(MAX_COLUMNS) {
        let width = thumb_width(columns);
        if width > best.1 + TIE_MARGIN_PX {
            best = (columns, width); // ties go to fewer columns
        }
    }
    let width = floor(best.1).max(floor(MIN_THUMB_WIDTH));
    #[allow(clippy::cast_precision_loss)]
    let height = floor(width as f64 * area.aspect);
    (best.0, width, height)
}

/// (preview width, preview height, strip thumbnail width, strip thumbnail height).
///
/// The filmstrip's thumbnails shrink (down to its minimum) until all `count` fit across the screen; the preview then
/// takes the height the filmstrip leaves.
#[must_use]
#[allow(clippy::cast_precision_loss)] // counts and sizes
pub fn gallery(
    count: usize,
    area: Area,
    preview_chrome: Chrome,
    strip_chrome: Chrome,
    max_w: f64,
) -> (i64, i64, i64, i64) {
    let count = count.max(1) as f64;
    let fitting = (area.width - (count - 1.0) * STRIP_SPACING) / count - strip_chrome.0;
    let strip_w = floor(STRIP_MIN_THUMB_WIDTH).max(floor(STRIP_THUMB_WIDTH).min(floor(fitting)));
    let strip_h = floor(strip_w as f64 * area.aspect);
    let room_h = area.height - GAP - (strip_h as f64 + strip_chrome.1) - preview_chrome.1;
    let preview_w = floor(MIN_THUMB_WIDTH.max(max_w.min(area.width - preview_chrome.0).min(room_h / area.aspect)));
    (preview_w, floor(preview_w as f64 * area.aspect), strip_w, strip_h)
}

/// Thumbnail width for list rows: as large as the list's largest, smaller when that many rows would not fit, down to
/// its minimum (then the list scrolls).
#[must_use]
#[allow(clippy::cast_precision_loss)] // counts
pub fn list_thumb(count: usize, area: Area, row_chrome: Chrome, panel_chrome: Chrome) -> i64 {
    let count = count.max(1) as f64;
    let row_h = (area.height - panel_chrome.1 - (count - 1.0) * LIST_SPACING) / count - row_chrome.1;
    floor(LIST_MIN_THUMB_WIDTH).max(floor(LIST_THUMB_WIDTH).min(floor(row_h / area.aspect)))
}

/// Pixels wide to keep each capture: the largest any view shows it (the views scale the same picture down).
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // pixel sizes, truncated as Python's int()
pub fn capture_width(preview_w: i64, screen_w: f64, scale: f64) -> i64 {
    ((preview_w as f64).max(screen_w * MAX_SCREEN_FRACTION) * scale) as i64
}

/// Python's `round`: halves to even.
#[allow(clippy::cast_possible_truncation)] // indices
fn round_even(value: f64) -> i64 {
    value.round_ties_even() as i64
}

/// The index selected after an arrow (`step` is (dx, dy)) from `index` among `count` shown windows.
///
/// In the grid (`grid_columns` given) up and down go to the card drawn above or below: rows are centred, so a short
/// row is shifted right by half its missing cards. Everywhere else the selection moves along the order and wraps.
#[must_use]
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)] // small indices
pub fn move_selection(index: Option<usize>, count: usize, step: (i64, i64), grid_columns: Option<i64>) -> usize {
    let (dx, dy) = step;
    let count = count as i64;
    let current = index.map_or(0, |i| i as i64);
    let current = if (0..count).contains(&current) { current } else { 0 };
    let Some(columns) = grid_columns.filter(|_| dy != 0) else {
        let along = if dx == 0 { dy } else { dx };
        return (current + along).rem_euclid(count) as usize;
    };
    let length = |row: i64| columns.min(count - row * columns);
    let offset = |row: i64| (columns - length(row)) as f64 / 2.0;
    let (row, col) = (current.div_euclid(columns), current.rem_euclid(columns));
    let target = (row + dy).clamp(0, (count - 1).div_euclid(columns));
    let shifted = round_even(col as f64 + offset(row) - offset(target));
    (target * columns + shifted.clamp(0, length(target) - 1)) as usize
}

/// The view used last (grid the first time).
///
/// # Errors
/// The file exists but cannot be read.
pub fn saved_view(state_dir: &Path) -> std::io::Result<View> {
    match std::fs::read_to_string(state_dir.join(VIEW_FILE)) {
        Ok(text) => Ok(View::named(text.trim()).unwrap_or(View::Grid)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(View::Grid),
        Err(err) => Err(err),
    }
}

/// Remember `view` for the next time.
///
/// # Errors
/// The state folder or the file cannot be written.
pub fn save_view(state_dir: &Path, view: View) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    std::fs::write(state_dir.join(VIEW_FILE), view.name())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(address: &str, workspace: &str) -> Window {
        Window {
            address: address.to_owned(),
            stable_id: String::new(),
            wm_class: "app".to_owned(),
            initial_class: "app".to_owned(),
            title: address.to_owned(),
            workspace: workspace.to_owned(),
        }
    }

    #[test]
    fn minimised_and_hidden_away_windows_are_left_out_and_the_rest_keep_their_order() {
        let windows = [
            window("0x1", "2"),
            window("0x2", neodesk_core::compositor::MINIMISED_WORKSPACE),
            window("0x3", "special:gba"),
            window("0x4", "1"),
        ];
        let shown: Vec<String> =
            entries_of(&windows, &HashMap::<String, WindowApp>::new()).into_iter().map(|e| e.window.address).collect();
        assert_eq!(shown, ["0x1", "0x4"], "the Super+G overlay is shown as open nowhere");
    }
}
