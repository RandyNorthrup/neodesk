// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What the All applications grid shows: search, category, favourites-only, and the chosen sort.

use std::cmp::Ordering;
use std::collections::HashMap;

use neodesk_core::desktop_entries::{App, CATEGORY_GROUPS, OTHER};
use neodesk_core::restrictions::AccountRestrictions;
use neodesk_indexer::store::{lower, words};

use crate::packages::PackageInfo;
use crate::state::Usage;

/// The chip that shows every app.
pub const ALL: &str = "All";

/// The category chips, in order: All, the groups, Other.
#[must_use]
pub fn categories() -> Vec<&'static str> {
    let mut found = vec![ALL];
    found.extend(CATEGORY_GROUPS.iter().map(|(group, _)| *group));
    found.push(OTHER);
    found
}

/// Sort orders, in the order the sort menu lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    /// A to Z.
    Name,
    /// Z to A.
    NameDesc,
    /// Opened most often first.
    MostUsed,
    /// Opened most recently first.
    Recent,
    /// Largest package first.
    Largest,
}

impl Sort {
    /// Every order, as the menu lists them.
    pub const ALL: [Self; 5] = [Self::Name, Self::NameDesc, Self::MostUsed, Self::Recent, Self::Largest];

    /// The menu's label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name A–Z",
            Self::NameDesc => "Name Z–A",
            Self::MostUsed => "Most used",
            Self::Recent => "Recently used",
            Self::Largest => "Largest first",
        }
    }
}

/// Whether every word of `query` appears in the app's name, generic name, keywords or command.
#[must_use]
pub fn matches(app: &App, query: &str) -> bool {
    let lowered = lower(query);
    let haystack = lower(
        &app.match_fields().into_iter().map(|(text, _)| text).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "),
    );
    words(&lowered).iter().all(|w| haystack.contains(w))
}

/// A category that is not one of the chips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCategory(pub String);

/// Apps passing the search, the category chip and (on the Favorites side) being a favourite.
///
/// # Errors
/// `category` is not one of the chips.
pub fn visible<'a>(
    apps: &'a [App],
    query: &str,
    category: &str,
    favorites_only: bool,
    favorites: &dyn Fn(&str) -> bool,
) -> Result<Vec<&'a App>, UnknownCategory> {
    if !categories().contains(&category) {
        return Err(UnknownCategory(format!("unknown category {}", neodesk_core::pyrepr::string(category))));
    }
    Ok(apps
        .iter()
        .filter(|a| {
            matches(a, query) && (category == ALL || a.group() == category) && (!favorites_only || favorites(&a.id))
        })
        .collect())
}

/// Like [`visible`], additionally hiding applications blocked by the active account's [`AccountRestrictions`].
///
/// # Errors
/// `category` is not one of the chips.
pub fn visible_permitted<'a>(
    apps: &'a [App],
    query: &str,
    category: &str,
    favorites_only: bool,
    favorites: &dyn Fn(&str) -> bool,
    policy: &AccountRestrictions,
) -> Result<Vec<&'a App>, UnknownCategory> {
    let found = visible(apps, query, category, favorites_only, favorites)?;
    if !policy.enabled {
        return Ok(found);
    }
    Ok(found
        .into_iter()
        .filter(|app| {
            let exec = (!app.executable.is_empty()).then_some(app.executable.as_str());
            crate::launcher::is_app_permitted(policy, &app.id, exec)
        })
        .collect())
}

fn by_name(a: &App, b: &App) -> Ordering {
    lower(&a.name).cmp(&lower(&b.name))
}

/// `apps` in `sort` order; ties and unknown values fall back to the name.
#[must_use]
pub fn ordered<'a, S: std::hash::BuildHasher>(
    apps: &[&'a App],
    sort: Sort,
    usage: &Usage,
    packages: &HashMap<String, PackageInfo, S>,
) -> Vec<&'a App> {
    let mut sorted: Vec<&App> = apps.to_vec();
    sorted.sort_by(|a, b| by_name(a, b));
    match sort {
        Sort::Name => {}
        Sort::NameDesc => {
            sorted = apps.to_vec();
            sorted.sort_by(|a, b| by_name(b, a)); // stable, as sorted(reverse=True) is
        }
        Sort::MostUsed => sorted.sort_by_key(|a| -usage.count(&format!("app:{}", a.id))),
        Sort::Recent => sorted.sort_by(|a, b| {
            let when = |app: &App| -usage.last_used(&format!("app:{}", app.id));
            when(a).partial_cmp(&when(b)).unwrap_or(Ordering::Equal)
        }),
        Sort::Largest => sorted
            .sort_by_key(|a| packages.get(&a.filename).map_or(0, |info| -info.size_bytes.unwrap_or(0).cast_signed())),
    }
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, categories: &[&str]) -> App {
        App {
            id: format!("{}.desktop", name.to_lowercase()),
            name: name.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: vec!["thing".to_owned()],
            executable: String::new(),
            categories: categories.iter().map(|c| (*c).to_owned()).collect(),
            filename: format!("/apps/{name}"),
            icon: None,
        }
    }

    #[test]
    fn search_chips_and_favourites_filter() {
        let apps = [app("Browser", &["WebBrowser"]), app("calc", &["Calculator"])];
        let names = |found: Vec<&App>| found.into_iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(visible(&apps, "BRO", ALL, false, &|_| true).unwrap()), ["Browser"]);
        assert_eq!(names(visible(&apps, "thing", "Utilities", false, &|_| true).unwrap()), ["calc"]);
        assert_eq!(names(visible(&apps, "", ALL, true, &|id| id == "calc.desktop").unwrap()), ["calc"]);
        assert_eq!(visible(&apps, "", "Games", false, &|_| true).unwrap_err().0, "unknown category 'Games'");
    }

    #[test]
    fn sorting_falls_back_to_the_name() {
        let apps = [app("b", &[]), app("A", &[]), app("c", &[])];
        let refs: Vec<&App> = apps.iter().collect();
        let dir = tempfile::tempdir().unwrap();
        let usage = Usage::new(dir.path().join("usage.json"));
        let names = |found: Vec<&App>| found.into_iter().map(|a| a.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(ordered(&refs, Sort::Name, &usage, &HashMap::new())), ["A", "b", "c"]);
        assert_eq!(names(ordered(&refs, Sort::NameDesc, &usage, &HashMap::new())), ["c", "b", "A"]);
        assert_eq!(names(ordered(&refs, Sort::MostUsed, &usage, &HashMap::new())), ["A", "b", "c"]);
    }

    #[test]
    fn visible_permitted_hides_blocked_apps_and_keeps_settings() {
        let mut settings = app("Settings", &["Settings"]);
        settings.id = "org.neodesk.Settings.desktop".to_owned();
        let apps = [app("Browser", &["WebBrowser"]), app("Steam", &["Game"]), settings];
        let policy = AccountRestrictions {
            enabled: true,
            app_mode: neodesk_core::restrictions::AppRestrictionMode::Allowlist,
            allowed_apps: vec!["browser".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let names: Vec<String> = visible_permitted(&apps, "", ALL, false, &|_| true, &policy)
            .expect("visible")
            .into_iter()
            .map(|a| a.name.clone())
            .collect();
        assert_eq!(names, vec!["Browser", "Settings"]);
    }
}
