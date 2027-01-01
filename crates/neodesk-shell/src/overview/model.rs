// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure workspace grouping, natural workspace sorting, window filtering, and next-empty slot logic.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use neodesk_core::compositor::{Window, is_hidden_away, is_minimised};

/// One workspace column shown in the Workspace Overview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceGroup {
    /// Compositor workspace name (e.g. `"1"`, `"2"`, `"code"`).
    pub name: String,
    /// Visible windows on this workspace, preserving compositor focus recency order.
    pub windows: Vec<Window>,
}

/// Compare two workspace names naturally: positive integers ascending first, then named workspaces case-insensitively.
#[must_use]
pub fn compare_workspace_names(a: &str, b: &str) -> Ordering {
    match (a.parse::<u32>(), b.parse::<u32>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)),
    }
}

/// Group `windows` into ordered [`WorkspaceGroup`]s, excluding hidden special workspaces and minimised windows, and
/// filtering case-insensitively by `query` across window title, class, initial class, and workspace name.
#[must_use]
pub fn group_workspaces(windows: &[Window], query: &str) -> Vec<WorkspaceGroup> {
    let needle = query.trim().to_lowercase();
    let mut by_ws: BTreeMap<String, Vec<Window>> = BTreeMap::new();
    for win in windows {
        if is_hidden_away(win) || is_minimised(win) || win.workspace.is_empty() {
            continue;
        }
        if !needle.is_empty() && !matches_query(win, &needle) {
            continue;
        }
        by_ws.entry(win.workspace.clone()).or_default().push(win.clone());
    }
    let mut groups: Vec<WorkspaceGroup> =
        by_ws.into_iter().map(|(name, windows)| WorkspaceGroup { name, windows }).collect();
    groups.sort_by(|a, b| compare_workspace_names(&a.name, &b.name));
    groups
}

/// Return the smallest positive integer workspace name not currently occupied in `groups`.
#[must_use]
pub fn next_empty_workspace(groups: &[WorkspaceGroup]) -> String {
    let used: HashSet<u32> = groups.iter().filter_map(|g| g.name.parse::<u32>().ok()).collect();
    for slot in 1_u32..=99 {
        if !used.contains(&slot) {
            return slot.to_string();
        }
    }
    "100".to_owned()
}

fn matches_query(win: &Window, needle_lc: &str) -> bool {
    win.title.to_lowercase().contains(needle_lc)
        || win.wm_class.to_lowercase().contains(needle_lc)
        || win.initial_class.to_lowercase().contains(needle_lc)
        || win.workspace.to_lowercase().contains(needle_lc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(addr: &str, title: &str, cls: &str, ws: &str) -> Window {
        Window {
            address: addr.to_owned(),
            stable_id: String::new(),
            wm_class: cls.to_owned(),
            initial_class: cls.to_owned(),
            title: title.to_owned(),
            workspace: ws.to_owned(),
            blocked: false,
        }
    }

    #[test]
    fn groups_order_workspaces_naturally_and_skip_hidden() {
        let windows = vec![
            win("0x1", "Ten", "kitty", "10"),
            win("0x2", "Two", "chrome", "2"),
            win("0x3", "Hidden", "scratch", "special:scratch"),
            win("0x4", "Minimised", "chrome", "special:minimized"),
            win("0x5", "One", "subl", "1"),
            win("0x6", "Named", "kitty", "music"),
        ];
        let groups = group_workspaces(&windows, "");
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["1", "2", "10", "music"]);
        assert_eq!(next_empty_workspace(&groups), "3");
    }

    #[test]
    fn filter_matches_title_class_and_workspace() {
        let windows = vec![win("0x1", "Rust Docs", "google-chrome", "1"), win("0x2", "Terminal", "kitty", "2")];
        let by_title = group_workspaces(&windows, "rust");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].windows[0].address, "0x1");

        let by_class = group_workspaces(&windows, "KITTY");
        assert_eq!(by_class.len(), 1);
        assert_eq!(by_class[0].windows[0].address, "0x2");
    }
}
