// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Apps > Installed apps: search, sort and filter; Uninstall; Modify through a per-user override
//! (`neodesk.settings.pages.installed_apps`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use neodesk_core::desktop_entries::{self, App};
use neodesk_core::pyrepr::strip;
use neodesk_indexer::store::{lower, words};

use crate::packages::{self, PackageInfo, Source, UninstallError};
use crate::settings::controls::build::{action, choice, info, rows, search, text, toggle};
use crate::settings::controls::{
    Control, PageSpec, Res, Row, RowAction, Section, SettingError, always, get, options, set,
};
use crate::settings::personal::backends::app_overrides::{self, AppProperties, OverrideError, Overrides, Property};

/// At most this many apps are listed.
pub const APPS_SHOWN: usize = 40;
/// The icon of an app whose entry names none.
pub const FALLBACK_ICON: &str = "application-x-executable";
/// What installed each app is asked again after this long (pacman is slow to ask for every app).
pub const CATALOGUE_TTL: Duration = Duration::from_secs(30);
/// How the list can be sorted.
pub const SORTS: [(&str, &str); 3] =
    [("name", "Name"), ("size", "Size (largest first)"), ("source", "Where it came from")];
/// Which apps the list can show.
pub const FILTERS: [(&str, &str); 4] = [
    ("all", "All apps"),
    ("removable", "Apps you can uninstall"),
    ("modified", "Apps you modified"),
    ("flatpak", "Flatpak apps"),
];
/// Bytes in a megabyte as sizes are shown.
pub const MB: f64 = 1_000_000.0;
/// Sources in the order "Where it came from" lists them.
pub const SOURCE_ORDER: [Source; 6] =
    [Source::Repository, Source::Foreign, Source::Flatpak, Source::Windows, Source::Android, Source::Unknown];

/// Where an app came from, as people read it.
#[must_use]
pub fn source_label(source: Source) -> &'static str {
    match source {
        Source::Repository => "App Store",
        Source::Foreign => "Third-party package",
        Source::Flatpak => "Flatpak",
        Source::Windows => "Windows app",
        Source::Android => "Android app",
        Source::Unknown => "Not from a package",
    }
}

/// A package size for people (" · 2 MB"; "" when unknown or nothing).
#[must_use]
pub fn size_text(info: &PackageInfo) -> String {
    match info.size_bytes {
        #[allow(clippy::cast_precision_loss)] // shown in whole megabytes
        Some(bytes) if bytes > 0 => format!(" · {:.0} MB", bytes as f64 / MB),
        _ => String::new(),
    }
}

/// The installed apps.
pub type Apps = Rc<dyn Fn() -> Vec<App>>;
/// What installed each desktop file.
pub type Catalogue = Rc<dyn Fn(&[String]) -> Result<HashMap<String, PackageInfo>, String>>;
/// Removes an app's package.
pub type Uninstall = Rc<dyn Fn(&PackageInfo) -> Result<(), UninstallError>>;

fn unknown() -> PackageInfo {
    PackageInfo { source: Source::Unknown, package: None, size_bytes: None, system: false }
}

fn failed(err: &OverrideError) -> SettingError {
    SettingError(err.0.clone())
}

/// The list's search, sort and filter, and the app being modified.
#[derive(Debug, Clone)]
struct State {
    query: String,
    sort: String,
    filter: String,
    selected: String,
    /// The app whose Uninstall was pressed once.
    confirming: String,
}

/// The page's settings and their backends.
pub struct InstalledAppsPage {
    overrides: Overrides,
    apps: Apps,
    catalogue: Catalogue,
    uninstall: Uninstall,
    state: RefCell<State>,
    info: RefCell<HashMap<String, PackageInfo>>,
    read_at: Cell<Option<Instant>>,
}

impl InstalledAppsPage {
    /// The page, bound to its backends.
    #[must_use]
    pub fn new(overrides: Overrides, apps: Apps, catalogue: Catalogue, uninstall: Uninstall) -> Rc<Self> {
        Rc::new(Self {
            overrides,
            apps,
            catalogue,
            uninstall,
            state: RefCell::new(State {
                query: String::new(),
                sort: "name".to_owned(),
                filter: "all".to_owned(),
                selected: String::new(),
                confirming: String::new(),
            }),
            info: RefCell::new(HashMap::new()),
            read_at: Cell::new(None),
        })
    }

    /// The page reading the real system: user-installed optional apps only (mandatory NeoDesk OS
    /// apps are excluded from the uninstaller), pacman/Flatpak metadata, and the polkit helper.
    #[must_use]
    pub fn real(overrides: Overrides) -> Rc<Self> {
        let page = Self::new(
            overrides,
            Rc::new(|| {
                desktop_entries::user_applications()
                    .into_iter()
                    .filter(|app| !neodesk_core::helper::is_mandatory_app_id(&app.id))
                    .collect()
            }),
            Rc::new(|files: &[String]| packages::catalogue(files, &packages::run)),
            Rc::new(|info: &PackageInfo| packages::uninstall(info, &neodesk_core::helper::run_status)),
        );
        "removable".clone_into(&mut page.state.borrow_mut().filter);
        page
    }

    /// What installed each app (cached for [`CATALOGUE_TTL`]).
    ///
    /// # Errors
    /// pacman could not be asked.
    pub fn info(&self) -> Res<HashMap<String, PackageInfo>> {
        if self.read_at.get().is_none_or(|read| read.elapsed() > CATALOGUE_TTL) {
            let files: Vec<String> = (self.apps)().into_iter().map(|a| a.filename).collect();
            self.info.replace((self.catalogue)(&files).map_err(SettingError)?);
            self.read_at.set(Some(Instant::now()));
        }
        Ok(self.info.borrow().clone())
    }

    fn modified(&self, app_id: &str) -> Res<bool> {
        self.overrides.modified(app_id).map_err(|err| failed(&err))
    }

    /// Apps matching the search and filter, sorted.
    ///
    /// # Errors
    /// pacman could not be asked, or an override cannot be read.
    pub fn shown(&self) -> Res<Vec<App>> {
        let info = self.info()?;
        let state = self.state.borrow().clone();
        let query = lower(&state.query);
        let wanted = words(&query);
        let unknown = unknown();
        let meta = |app: &App| info.get(&app.filename).unwrap_or(&unknown).clone();
        let mut found = Vec::new();
        for app in (self.apps)() {
            if neodesk_core::helper::is_mandatory_app_id(&app.id) {
                continue;
            }
            let text = lower(&format!("{} {} {}", app.name, app.id, app.keywords.join(" ")));
            let package = meta(&app);
            let modified = self.modified(&app.id)?; // read for every app, whatever the filter, as the reference did
            let keep = match state.filter.as_str() {
                "removable" => package.removable(),
                "modified" => modified,
                "flatpak" => package.source == Source::Flatpak,
                _ => true,
            };
            if keep && wanted.iter().all(|w| text.contains(w)) {
                found.push(app);
            }
        }
        match state.sort.as_str() {
            "size" => found.sort_by_key(|a| std::cmp::Reverse(meta(a).size_bytes.unwrap_or(0))),
            "source" => found.sort_by_cached_key(|a| {
                (SOURCE_ORDER.iter().position(|s| *s == meta(a).source).unwrap_or(SOURCE_ORDER.len()), lower(&a.name))
            }),
            _ => {}
        }
        found.truncate(APPS_SHOWN);
        Ok(found)
    }

    /// Each app with Modify and (when possible) Uninstall.
    ///
    /// # Errors
    /// As [`Self::shown`].
    pub fn rows(self: &Rc<Self>) -> Res<Vec<Row>> {
        let info = self.info()?;
        let confirming = self.state.borrow().confirming.clone();
        let mut found = Vec::new();
        for app in self.shown()? {
            let meta = info.get(&app.filename);
            let mut detail = meta.map_or_else(String::new, |m| format!("{}{}", source_label(m.source), size_text(m)));
            if self.modified(&app.id)? {
                detail.push_str(" · modified");
            }
            let (selecting, id) = (Rc::clone(self), app.id.clone());
            let mut actions = vec![RowAction::new("Modify", move || selecting.select(&id))];
            if meta.is_some_and(PackageInfo::removable) {
                let label = if confirming == app.id { "Really uninstall" } else { "Uninstall" };
                let (removing, id) = (Rc::clone(self), app.id.clone());
                actions.push(RowAction::new(label, move || removing.remove(&id)).destructive());
            }
            let icon = app.icon.as_ref().and_then(IconExt::to_string).map(|i| i.to_string()).filter(|i| !i.is_empty());
            let mut row = Row::new(&app.name, detail.trim_start_matches([' ', '·']), actions, "");
            row.app_icon = icon.unwrap_or_else(|| FALLBACK_ICON.to_owned());
            found.push(row);
        }
        Ok(found)
    }

    /// Clear any armed `"Really uninstall"` confirmation (`#391`).
    pub fn clear_confirmation(&self) -> bool {
        let mut state = self.state.borrow_mut();
        let was_armed = !state.confirming.is_empty();
        state.confirming.clear();
        was_armed
    }

    /// Edit `app_id` in the Modify section.
    ///
    /// # Errors
    /// Its properties cannot be read.
    pub fn select(&self, app_id: &str) -> Res<String> {
        let mut state = self.state.borrow_mut();
        state.confirming.clear();
        app_id.clone_into(&mut state.selected);
        drop(state);
        Ok(format!("Modifying {}: change it below", self.props()?.name))
    }

    /// Uninstall after a second press (pacman apps ask for the administrator password).
    ///
    /// # Errors
    /// The app is gone, or it was not removed.
    pub fn remove(&self, app_id: &str) -> Res<String> {
        let app = (self.apps)().into_iter().find(|a| a.id == app_id);
        let meta = match &app {
            Some(app) => self.info()?.get(&app.filename).cloned(),
            None => None,
        };
        let (Some(app), Some(meta)) = (app, meta) else {
            return Err(SettingError::new("that app is no longer installed"));
        };
        if self.state.borrow().confirming != app_id {
            app_id.clone_into(&mut self.state.borrow_mut().confirming);
            return Ok(format!("Press Really uninstall to remove {}", app.name));
        }
        self.state.borrow_mut().confirming.clear();
        (self.uninstall)(&meta).map_err(|err| SettingError(err.0))?;
        self.read_at.set(None);
        Ok(format!("{} was removed", app.name))
    }

    // Modify ---------------------------------------------------------------------------------------------------

    fn app_id(&self) -> Res<String> {
        let selected = self.state.borrow().selected.clone();
        if selected.is_empty() {
            return Err(SettingError::new("press Modify on an app first"));
        }
        Ok(selected)
    }

    fn is_selected(&self) -> bool {
        !self.state.borrow().selected.is_empty()
    }

    /// The selected app's properties.
    ///
    /// # Errors
    /// None is selected, or its entry cannot be read.
    pub fn props(&self) -> Res<AppProperties> {
        self.overrides.read(&self.app_id()?).map_err(|err| failed(&err))
    }

    /// Save a change of one property as the app's override.
    ///
    /// # Errors
    /// None is selected, or the change is not valid or cannot be saved.
    pub fn change(&self, name: &str, value: Property) -> Res<()> {
        self.state.borrow_mut().confirming.clear();
        let app_id = self.app_id()?;
        let changed = app_overrides::with_value(&self.props()?, name, value).map_err(|err| failed(&err))?;
        self.overrides.write(&app_id, &changed).map_err(|err| failed(&err))
    }

    /// Remove the override: the app's original properties come back.
    ///
    /// # Errors
    /// None is selected, or the override cannot be removed.
    pub fn reset(&self) -> Res<String> {
        self.state.borrow_mut().confirming.clear();
        self.overrides.reset(&self.app_id()?).map_err(|err| failed(&err))?;
        Ok("Back to the original".to_owned())
    }

    fn field(self: &Rc<Self>, label: &str, name: &'static str, description: &str, placeholder: &str) -> Control {
        let (reading, writing) = (Rc::clone(self), Rc::clone(self));
        text(
            label,
            get(move || {
                if !reading.is_selected() {
                    return Ok(String::new());
                }
                match reading.props()?.get(name) {
                    Some(Property::Text(value)) => Ok(value),
                    _ => Ok(String::new()),
                }
            }),
            set(move |value: String| writing.change(name, Property::Text(strip(&value).to_owned()))),
            placeholder,
            description,
        )
    }

    fn list_field(
        self: &Rc<Self>,
        label: &str,
        name: &'static str,
        separator: &'static str,
        description: &str,
    ) -> Control {
        let (reading, writing) = (Rc::clone(self), Rc::clone(self));
        text(
            label,
            get(move || {
                if !reading.is_selected() {
                    return Ok(String::new());
                }
                match reading.props()?.get(name) {
                    Some(Property::List(items)) => Ok(items.join(separator)),
                    _ => Ok(String::new()),
                }
            }),
            set(move |value: String| {
                let cut = strip(separator);
                let parts: Vec<&str> = if cut.is_empty() { words(&value) } else { value.split(cut).collect() };
                let items = parts.into_iter().map(strip).filter(|x| !x.is_empty()).map(str::to_owned).collect();
                writing.change(name, Property::List(items))
            }),
            "",
            description,
        )
    }

    fn switch(self: &Rc<Self>, label: &str, name: &'static str) -> Control {
        let (reading, writing) = (Rc::clone(self), Rc::clone(self));
        toggle(
            label,
            get(move || Ok(reading.is_selected() && matches!(reading.props()?.get(name), Some(Property::Flag(true))))),
            set(move |value: bool| writing.change(name, Property::Flag(value))),
            "",
        )
    }

    fn state_setter(self: &Rc<Self>, apply: fn(&mut State, String)) -> crate::settings::controls::Set<String> {
        let page = Rc::clone(self);
        set(move |value: String| {
            let mut state = page.state.borrow_mut();
            state.confirming.clear();
            apply(&mut state, value);
            Ok(())
        })
    }

    fn state_reader(self: &Rc<Self>, read: fn(&State) -> String) -> crate::settings::controls::Get<String> {
        let page = Rc::clone(self);
        always(move || read(&page.state.borrow()))
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (listing, naming, resetting) = (Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![
            Section::new(
                "Apps",
                vec![
                    search(
                        "Search apps",
                        self.state_reader(|s| s.query.clone()),
                        self.state_setter(|s, v| s.query = v),
                        "Name or keyword",
                        true,
                    ),
                    rows("Installed apps", get(move || listing.rows()), "No app matches", ""),
                ],
            ),
            Section::new(
                "Modify",
                vec![
                    info(
                        "App",
                        get(move || {
                            if naming.is_selected() {
                                Ok(naming.props()?.name)
                            } else {
                                Ok("Press Modify on an app".to_owned())
                            }
                        }),
                    ),
                    self.field("Name", "name", "", ""),
                    self.field("Icon", "icon", "An icon name or an image file", ""),
                    self.field("Command", "command", "Arguments included, e.g. firefox --private-window %u", ""),
                    self.switch("Hide from menus", "hidden"),
                    self.switch("Launch at login", "autostart"),
                    action(
                        "Reset to original",
                        get(move || resetting.reset().map(Some)),
                        "Removes every change made here",
                        false,
                    ),
                ],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        vec![
            Section::new(
                "List",
                vec![
                    choice(
                        "Sort by",
                        always(|| options(&SORTS)),
                        self.state_reader(|s| s.sort.clone()),
                        self.state_setter(|s, v| s.sort = v),
                        "",
                    ),
                    choice(
                        "Show",
                        always(|| options(&FILTERS)),
                        self.state_reader(|s| s.filter.clone()),
                        self.state_setter(|s, v| s.filter = v),
                        "",
                    ),
                ],
            ),
            Section::new(
                "More properties",
                vec![
                    self.field("Working folder", "working_folder", "", "/srv/projects"),
                    self.list_field("Environment variables", "environment", " ", "NAME=value, separated by spaces"),
                    self.switch("Run in a terminal", "terminal"),
                    self.list_field("Categories", "categories", "; ", "Where menus file it, e.g. Development; Utility"),
                    self.list_field("Search keywords", "keywords", ", ", "Extra words the launcher finds it by"),
                ],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced, leave) = (Rc::clone(self), Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "installed-apps",
            "Installed apps",
            "view-app-grid-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
        .with_on_leave(move || {
            leave.clear_confirmation();
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::personal::pages::appearance::tests::controls;
    use crate::settings::structure;

    const VIEWER: &str =
        "[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer %f\nKeywords=photo;\nCategories=Graphics;\n";

    pub(crate) fn app(id: &str, name: &str, filename: &str, keywords: &[&str]) -> App {
        App {
            id: id.to_owned(),
            name: name.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
            executable: "x".to_owned(),
            categories: Vec::new(),
            filename: filename.to_owned(),
            icon: None,
        }
    }

    fn info(source: Source, package: &str, size: u64, system: bool) -> PackageInfo {
        PackageInfo { source, package: Some(package.to_owned()), size_bytes: Some(size), system }
    }

    fn page() -> (Rc<InstalledAppsPage>, Rc<RefCell<Vec<String>>>, tempfile::TempDir) {
        let (desktop, home) = structure::desktop();
        let system = home.path().join("system");
        std::fs::create_dir_all(system.join("applications")).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(system.join("applications/viewer.desktop"), VIEWER).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(system.join("applications/tool.desktop"), VIEWER.replace("Viewer", "Tool"))
            .unwrap_or_else(|err| panic!("{err}"));
        let apps = vec![
            app("viewer.desktop", "Viewer", "/v", &["photo"]),
            app("tool.desktop", "Tool", "/t", &[]),
            app("big.desktop", "Big Game", "/b", &[]),
        ];
        let infos: HashMap<String, PackageInfo> = [
            ("/v".to_owned(), info(Source::Repository, "viewer", 2_000_000, false)),
            ("/t".to_owned(), info(Source::Repository, "coreutils", 1_000, true)),
            (
                "/b".to_owned(),
                PackageInfo { size_bytes: Some(900_000_000), ..info(Source::Flatpak, "com.big.Game", 0, false) },
            ),
        ]
        .into_iter()
        .collect();
        let removed: Rc<RefCell<Vec<String>>> = Rc::default();
        let removing = Rc::clone(&removed);
        let page = InstalledAppsPage::new(
            Overrides::new(&desktop.dirs, Some(vec![system])),
            Rc::new(move || apps.clone()),
            Rc::new(move |_files: &[String]| Ok(infos.clone())),
            Rc::new(move |info: &PackageInfo| {
                let package = info.package.clone().unwrap_or_default();
                if package == "com.big.Game" {
                    return Err(UninstallError("com.big.Game was not removed: busy".to_owned()));
                }
                removing.borrow_mut().push(package);
                Ok(())
            }),
        );
        (page, removed, home)
    }

    fn titles(page: &Rc<InstalledAppsPage>) -> Vec<String> {
        page.rows().unwrap_or_else(|err| panic!("{err}")).into_iter().map(|r| r.title).collect()
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, home) = structure::desktop();
        let apps = vec![app("viewer.desktop", "Viewer", "/v", &[])];
        let infos: HashMap<String, PackageInfo> =
            [("/v".to_owned(), info(Source::Repository, "viewer", 2_000_000, false))].into_iter().collect();
        let page = InstalledAppsPage::new(
            Overrides::new(&desktop.dirs, Some(vec![home.path().to_path_buf()])),
            Rc::new(move || apps.clone()),
            Rc::new(move |_files: &[String]| Ok(infos.clone())),
            Rc::new(|_info: &PackageInfo| Ok(())),
        );
        assert_eq!(structure::render(&page.spec()), structure::golden("installed-apps"));
    }

    #[test]
    fn search_sort_and_filter() {
        let (page, _, _home) = page();
        let found = controls(&page.spec());
        let set_text = |label: &str, value: &str| match found.get(label) {
            Some(Control::Search(c)) => (c.set)(value.to_owned()),
            Some(Control::Choice(c)) => (c.set)(value.to_owned()),
            _ => panic!("no {label}"),
        };
        assert_eq!(titles(&page), ["Viewer", "Tool", "Big Game"]);
        assert_eq!(set_text("Search apps", "photo"), Ok(()));
        assert_eq!(titles(&page), ["Viewer"]);
        assert_eq!(set_text("Search apps", ""), Ok(()));
        assert_eq!(set_text("Sort by", "size"), Ok(()));
        let listed = page.rows().unwrap_or_default();
        assert_eq!(listed.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Big Game", "Viewer", "Tool"]);
        assert_eq!(listed[0].detail, "Flatpak · 900 MB");
        assert_eq!(listed[0].app_icon, FALLBACK_ICON);
        assert_eq!(listed[2].actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Modify"]);
        assert_eq!(set_text("Show", "removable"), Ok(()));
        assert_eq!(titles(&page), ["Big Game", "Viewer"]);
        assert_eq!(set_text("Sort by", "source"), Ok(()));
        assert_eq!(set_text("Show", "all"), Ok(()));
        assert_eq!(titles(&page), ["Tool", "Viewer", "Big Game"]);
    }

    #[test]
    fn uninstall_asks_twice() {
        let (page, removed, _home) = page();
        assert_eq!(page.remove("viewer.desktop"), Ok("Press Really uninstall to remove Viewer".to_owned()));
        let rows = page.rows().unwrap_or_default();
        let viewer = rows.iter().find(|r| r.title == "Viewer").map(|r| r.actions[1].label.clone());
        assert_eq!(viewer.as_deref(), Some("Really uninstall"));
        assert!(removed.borrow().is_empty());
        assert_eq!(page.remove("viewer.desktop"), Ok("Viewer was removed".to_owned()));
        assert_eq!(removed.borrow().as_slice(), ["viewer"]);
        assert!(page.remove("big.desktop").is_ok());
        assert_eq!(page.remove("big.desktop"), Err(SettingError::new("com.big.Game was not removed: busy")));
        assert_eq!(page.remove("gone.desktop"), Err(SettingError::new("that app is no longer installed")));
    }

    #[test]
    fn uninstall_confirmation_disarms_on_leave_modify_and_filter_changes() {
        let (page, removed, _home) = page();
        let spec = page.spec();
        let viewer_label = |p: &Rc<InstalledAppsPage>| {
            p.rows().unwrap_or_default().into_iter().find(|r| r.title == "Viewer").map(|r| r.actions[1].label.clone())
        };

        // 1. PageSpec::on_leave (Settings close, page switch, or expiry) clears armed confirmation.
        assert_eq!(page.remove("viewer.desktop"), Ok("Press Really uninstall to remove Viewer".to_owned()));
        assert_eq!(viewer_label(&page).as_deref(), Some("Really uninstall"));
        (spec.on_leave.as_ref().expect("installed-apps registers on_leave"))();
        assert_eq!(viewer_label(&page).as_deref(), Some("Uninstall"));
        // A single click after leaving must only arm again, never remove on the first click.
        assert_eq!(page.remove("viewer.desktop"), Ok("Press Really uninstall to remove Viewer".to_owned()));
        assert!(removed.borrow().is_empty());

        // 2. Pressing Modify disarms any pending Uninstall confirmation.
        assert!(page.select("viewer.desktop").is_ok());
        assert_eq!(viewer_label(&page).as_deref(), Some("Uninstall"));

        // 3. Changing Search / Sort / Show disarms any pending Uninstall confirmation.
        assert!(page.remove("viewer.desktop").is_ok());
        assert_eq!(viewer_label(&page).as_deref(), Some("Really uninstall"));
        let found = controls(&spec);
        let Some(Control::Search(search)) = found.get("Search apps") else { panic!("no Search apps") };
        assert_eq!((search.set)("view".to_owned()), Ok(()));
        assert_eq!(viewer_label(&page).as_deref(), Some("Uninstall"));
        assert!(removed.borrow().is_empty());
    }

    #[test]
    fn modify_and_reset() {
        let (page, _, _home) = page();
        let found = controls(&page.spec());
        let text_of = |label: &str| match found.get(label) {
            Some(Control::Text(c)) => c.clone(),
            _ => panic!("no {label}"),
        };
        assert_eq!((text_of("Name").get)(), Ok(String::new()));
        assert_eq!((text_of("Name").set)("x".into()), Err(SettingError::new("press Modify on an app first")));
        let viewer = page.rows().unwrap_or_default().into_iter().find(|r| r.title == "Viewer");
        let modify = viewer.map_or_else(|| panic!("no Modify"), |r| r.actions[0].clone());
        assert_eq!((modify.run)(String::new()), Ok(Some("Modifying Viewer: change it below".to_owned())));
        assert_eq!((text_of("Name").set)("  Photos ".into()), Ok(()));
        assert_eq!((text_of("Environment variables").set)("A=1  B=two".into()), Ok(()));
        assert_eq!((text_of("Categories").set)("Graphics; Viewer".into()), Ok(()));
        assert_eq!((text_of("Search keywords").set)("photo, picture".into()), Ok(()));
        let props = page.props().unwrap_or_default();
        assert_eq!(
            (props.name.as_str(), props.environment.clone()),
            ("Photos", vec!["A=1".to_owned(), "B=two".to_owned()])
        );
        assert_eq!(props.keywords, ["photo", "picture"]);
        assert_eq!((text_of("Categories").get)(), Ok("Graphics; Viewer".to_owned()));
        assert!(page.rows().unwrap_or_default().iter().any(|r| r.detail.ends_with("· modified")));
        assert_eq!(
            (text_of("Working folder").set)("/does/not/exist".into()),
            Err(SettingError::new("/does/not/exist is not a folder"))
        );
        assert_eq!(page.reset(), Ok("Back to the original".to_owned()));
        assert_eq!(page.props().map(|p| p.name), Ok("Viewer".to_owned()));
    }
}
