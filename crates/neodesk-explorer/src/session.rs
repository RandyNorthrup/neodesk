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

use std::path::{Path, PathBuf};

use neodesk_core::config::ExplorerConfig;
use neodesk_explorer_core::address::{HOME_NAME, Place, SETTINGS_NAME};

/// The state file, below `$XDG_STATE_HOME`.
const FILE: &str = "neodesk/explorer/session";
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
        Place::Settings => SETTINGS_NAME.to_owned(),
        Place::Folder(uri) | Place::Search { root: uri, .. } => uri.clone(),
    }
}

fn place_of(line: &str) -> Option<Place> {
    match line {
        "" => None,
        HOME_NAME => Some(Place::Home),
        SETTINGS_NAME => Some(Place::Settings),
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

/// Keep a closing window's tabs for the next start; a file that cannot be written is told in the log.
pub fn save(state_home: &Path, places: &[Place], shown: usize) {
    let path = file(state_home);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| neodesk_core::paths::write_atomic(&path, &render(places, shown)));
    if let Err(err) = written {
        gtk::glib::g_warning!("neodesk-explorer", "{}: the session is not kept: {err}", path.display());
    }
}

/// What a window opened with nothing given shows: its tabs and the one shown (`MainPageViewModel.OnNavigatedToAsync`).
#[must_use]
pub fn startup(options: &ExplorerConfig, state_home: &Path) -> (Vec<Place>, usize) {
    let home = || (vec![Place::Home], 0);
    match options.startup.as_str() {
        "pages" => {
            let pages: Vec<Place> = options.startup_pages.iter().filter_map(|page| place_of(page)).collect();
            if pages.is_empty() { home() } else { (pages, 0) }
        }
        "continue" => std::fs::read_to_string(file(state_home)).ok().and_then(|text| parse(&text)).unwrap_or_else(home),
        _ => home(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut options = ExplorerConfig::default();
        assert_eq!(options.startup, "continue", "the default");
        assert_eq!(startup(&options, state.path()), (vec![Place::Home], 0), "no session yet: Home");
        save(state.path(), &[Place::Settings, Place::Home], 1);
        assert_eq!(startup(&options, state.path()), (vec![Place::Settings, Place::Home], 1));
        options.startup = "new-tab".to_owned();
        assert_eq!(startup(&options, state.path()), (vec![Place::Home], 0));
        options.startup = "pages".to_owned();
        options.startup_pages = vec!["Home".to_owned(), "/srv".to_owned()];
        assert_eq!(startup(&options, state.path()), (vec![Place::Home, Place::path(Path::new("/srv"))], 0));
        options.startup_pages.clear();
        assert_eq!(startup(&options, state.path()), (vec![Place::Home], 0), "no page chosen: Home");
    }
}
