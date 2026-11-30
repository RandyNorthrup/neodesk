// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/NavigationToolbarViewModel.cs (MIT)

//! What the address bar suggests while a path is typed (NAV-05, `PopulateOmnibarSuggestionsForPathMode`): with nothing
//! typed (or Home, Settings), the paths gone to through it before (`PathHistoryList`, the latest first, ten at most,
//! kept in `$XDG_STATE_HOME/neodesk/explorer/path-history`); otherwise the folders of the typed path's parent whose
//! names begin with its last part, and, when they are fewer than ten, the first one's folders after them.

use std::path::{Path, PathBuf};

/// `MaxSuggestionsCount`.
pub const MAX: usize = 10;
/// The history's file, below `$XDG_STATE_HOME`.
pub const HISTORY: &str = "neodesk/explorer/path-history";

/// One suggestion: where it goes, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// The folder.
    pub path: PathBuf,
    /// What the list says (`DisplayName`: the path, or the first match's name and its folder's).
    pub shown: String,
}

/// The folders in `folder` whose names begin with `prefix` (case aside), by name, `max` at most; hidden ones (a dot)
/// only when `prefix` asks for them.
fn folders(folder: &Path, prefix: &str, max: usize) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(folder) else { return Vec::new() };
    let wanted = prefix.to_lowercase();
    let mut found: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir())))
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&wanted) && (!name.starts_with('.') || wanted.starts_with('.'))
        })
        .map(|e| e.path())
        .collect();
    found.sort_by(|a, b| crate::natural::compare(&a.to_string_lossy(), &b.to_string_lossy()));
    found.truncate(max);
    found
}

/// The suggestions for `typed`, resolved to the local path `typed_path` (None: not a local path); `history` the paths
/// gone to before.
#[must_use]
pub fn suggest(typed: &str, typed_path: Option<&Path>, history: &[String]) -> Vec<Suggestion> {
    let text = typed.trim();
    if text.is_empty() || ["Home", "Settings"].contains(&text) {
        return history.iter().map(|p| Suggestion { path: PathBuf::from(p), shown: p.clone() }).collect();
    }
    let Some(path) = typed_path else { return Vec::new() };
    let ends_in_separator = text.ends_with('/') || text.ends_with('\\');
    let (parent, prefix) = if ends_in_separator {
        (path.to_path_buf(), String::new())
    } else {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (path.parent().map_or_else(|| path.to_path_buf(), Path::to_path_buf), name)
    };
    let current = folders(&parent, &prefix, MAX);
    let mut found: Vec<Suggestion> =
        current.iter().map(|p| Suggestion { path: p.clone(), shown: p.display().to_string() }).collect();
    if let Some(first) = current.first().filter(|_| current.len() < MAX) {
        let first_name = first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for sub in folders(first, "", MAX - current.len()) {
            let name = sub.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            found.push(Suggestion { path: sub, shown: format!("{first_name}/{name}") });
        }
    }
    found
}

/// The suggestions asked for while typing, listed on a worker (a slow folder: a network share, a sleeping disk, must
/// not stop the window): an answer is shown only when what it was asked for is still what is typed
/// (`PopulateOmnibarSuggestionsForPathMode` drops results superseded by a newer input).
#[derive(Debug, Default)]
pub struct Asking {
    typed: String,
}

/// What one ask was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket(String);

impl Asking {
    /// Suggestions are asked for `typed`, which is what is typed now.
    pub fn ask(&mut self, typed: &str) -> Ticket {
        typed.clone_into(&mut self.typed);
        Ticket(typed.to_owned())
    }

    /// The answer to `ticket`, when it is still the current one; None when the text has changed since.
    #[must_use]
    pub fn answer(&self, ticket: &Ticket, found: Vec<Suggestion>) -> Option<Vec<Suggestion>> {
        (ticket.0 == self.typed).then_some(found)
    }
}

/// The history kept in `state_home` (none when there is none, or it cannot be read).
#[must_use]
pub fn history(state_home: &Path) -> Vec<String> {
    std::fs::read_to_string(state_home.join(HISTORY))
        .map(|text| text.lines().filter(|l| !l.is_empty()).take(MAX).map(str::to_owned).collect())
        .unwrap_or_default()
}

/// `SavePathToHistory`: `path` first in the history, once; ten kept. A path with a line break in its name is not
/// kept: the history has a path a line.
///
/// # Errors
/// The history cannot be written.
pub fn remember(state_home: &Path, path: &str) -> std::io::Result<()> {
    if path.contains(['\n', '\r']) {
        return Ok(());
    }
    let mut kept = history(state_home);
    kept.retain(|p| p != path);
    kept.insert(0, path.to_owned());
    kept.truncate(MAX);
    let file = state_home.join(HISTORY);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    neodesk_core::paths::write_atomic(&file, &(kept.join("\n") + "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_that_begin_so_then_the_first_ones_inside() {
        let home = tempfile::tempdir().unwrap();
        for folder in ["Documents/Projects", "Documents/Taxes", "Downloads", "Music", ".dotted"] {
            std::fs::create_dir_all(home.path().join(folder)).unwrap();
        }
        std::fs::write(home.path().join("Doc.txt"), "a file").unwrap();
        let typed = home.path().join("do");
        let shown: Vec<String> = suggest("x/do", Some(&typed), &[]).into_iter().map(|s| s.shown).collect();
        let base = home.path().display();
        assert_eq!(
            shown,
            [
                format!("{base}/Documents"),
                format!("{base}/Downloads"),
                "Documents/Projects".to_owned(),
                "Documents/Taxes".to_owned()
            ]
        );
        let all = suggest("x/", Some(home.path()), &[]);
        assert_eq!(all.len(), 5, "a folder's own: its folders, then the first one's ({all:?})");
        assert_eq!(suggest("x/zz", Some(&home.path().join("zz")), &[]), Vec::new());
    }

    #[test]
    fn an_answer_to_what_is_no_longer_typed_is_dropped() {
        let mut asking = Asking::default();
        let found = vec![Suggestion { path: PathBuf::from("/srv"), shown: "/srv".to_owned() }];
        let first = asking.ask("/s");
        let second = asking.ask("/sr");
        assert_eq!(asking.answer(&first, found.clone()), None, "typed on since: dropped");
        assert_eq!(asking.answer(&second, found.clone()), Some(found.clone()));
        let _ = asking.ask("/s"); // typed back to the first text: its answer is the current one again
        assert_eq!(asking.answer(&first, found.clone()), Some(found));
    }

    #[test]
    fn the_history_is_ten_the_latest_first() {
        let state = tempfile::tempdir().unwrap();
        for n in 0..12 {
            remember(state.path(), &format!("/p{n}")).unwrap();
        }
        remember(state.path(), "/p5").unwrap();
        let kept = history(state.path());
        assert_eq!(kept.len(), MAX);
        assert_eq!(&kept[..3], ["/p5", "/p11", "/p10"]);
        remember(state.path(), "/a\nb").unwrap();
        assert_eq!(history(state.path())[0], "/p5", "a name with a line break is not kept");
        let shown = suggest("", None, &kept);
        assert_eq!(shown.first().map(|s| s.shown.as_str()), Some("/p5"), "nothing typed: the history");
    }
}
