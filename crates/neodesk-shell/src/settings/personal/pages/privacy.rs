//! Settings, Search & privacy page: what the launcher sends and reads; indexed folders and history
//! (`neodesk.settings.pages.privacy`).

use std::rc::Rc;

use neodesk_core::config::{self, BROWSERS, SearchConfig, Value as ConfigValue};
use neodesk_core::ipc::{self, IpcError, Request};
use neodesk_core::process::python_os_error;
use neodesk_core::pyrepr::strip;

use crate::launcher::web;
use crate::settings::context::Desktop;
use crate::settings::controls::build::{action, choice, items, text, toggle};
use crate::settings::controls::{Options, PageSpec, Res, Section, SettingError, always, get, options, set};
use crate::settings::personal::pages::appearance::NOTHING;
use crate::state::USAGE_FILE;

/// The file index's socket name.
pub const INDEXER: &str = "indexer";

/// A browser's name as people know it.
#[must_use]
pub fn browser_name(key: &str) -> String {
    web::BROWSERS.iter().find(|(k, _, _)| *k == key).map_or(key, |(_, name, _)| name).to_owned()
}

/// The page's settings and their backends.
pub struct Privacy {
    desktop: Rc<Desktop>,
}

impl Privacy {
    /// The page, bound to the config and the indexer.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop) })
    }

    /// The [search] settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn search(&self) -> Res<SearchConfig> {
        Ok(self.desktop.load()?.search)
    }

    /// Add a folder (absolute or ~/…) to `indexed_folders` or `excluded_folders`.
    ///
    /// # Errors
    /// Not a folder, or the config cannot be saved.
    pub fn add_folder(&self, key: &'static str, text: &str) -> Res<()> {
        let value = strip(text);
        if value.is_empty() {
            return Ok(());
        }
        let path = (value.starts_with('~') || value.starts_with('/'))
            .then(|| config::expand_home(value, &self.desktop.dirs.home).ok())
            .flatten();
        if !path.is_some_and(|p| p.is_dir()) {
            return Err(SettingError(format!("{value} is not a folder")));
        }
        let search = self.search()?;
        let mut current = if key == "indexed_folders" { search.indexed_folders } else { search.excluded_folders };
        if !current.iter().any(|f| f == value) {
            current.push(value.to_owned());
            self.desktop.set_config("search", key, &ConfigValue::List(current))?;
        }
        Ok(())
    }

    /// Forget which results were opened and when.
    ///
    /// # Errors
    /// The history cannot be removed.
    pub fn clear_usage(&self) -> Res<String> {
        let path = self.desktop.dirs.state_dir().join(USAGE_FILE);
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                Err(SettingError(python_os_error(&err, &path.to_string_lossy())))
            }
            _ => Ok("Usage history cleared".to_owned()),
        }
    }

    /// Ask the indexer to rescan everything.
    ///
    /// # Errors
    /// The indexer is not running, or it refused.
    pub fn rebuild(&self) -> Res<String> {
        let socket = self.desktop.dirs.socket(INDEXER).map_err(|err| SettingError(err.to_string()))?;
        match ipc::call(&socket, &Request::new("rebuild"), ipc::DEFAULT_TIMEOUT) {
            Ok(_) => Ok("The file index is being rebuilt".to_owned()),
            Err(IpcError::Io(_)) => {
                Err(SettingError::new("the file index is not running (systemctl --user start neodesk-indexer)"))
            }
            Err(err) => Err(SettingError(format!("the file index was not rebuilt: {err}"))),
        }
    }

    /// Browsers whose history is read.
    ///
    /// # Errors
    /// Not browsers NeoDesk reads, or the config cannot be saved.
    pub fn set_browsers(&self, names: Vec<String>) -> Res<()> {
        self.desktop.set_config("search", "browsers", &ConfigValue::List(names))
    }

    /// The browsers not read yet.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn browser_choices(&self) -> Res<Options> {
        let read = self.search()?.browsers;
        let mut found = options(&[NOTHING]);
        found.extend(
            BROWSERS.iter().filter(|b| !read.iter().any(|r| r == *b)).map(|b| ((*b).to_owned(), browser_name(b))),
        );
        Ok(found)
    }

    /// Read one more browser.
    ///
    /// # Errors
    /// As [`Self::set_browsers`].
    pub fn add_browser(&self, name: &str) -> Res<()> {
        if name.is_empty() {
            return Ok(());
        }
        let mut browsers = self.search()?.browsers;
        browsers.push(name.to_owned());
        self.set_browsers(browsers)
    }

    fn reader<T: 'static>(self: &Rc<Self>, f: fn(SearchConfig) -> T) -> crate::settings::controls::Get<T> {
        let page = Rc::clone(self);
        get(move || Ok(f(page.search()?)))
    }

    fn list_setter(&self, key: &'static str) -> crate::settings::controls::Set<Vec<String>> {
        let desktop = Rc::clone(&self.desktop);
        set(move |values: Vec<String>| desktop.set_config("search", key, &ConfigValue::List(values)))
    }

    fn folder_adder(self: &Rc<Self>, key: &'static str) -> crate::settings::controls::Set<String> {
        let page = Rc::clone(self);
        set(move |value: String| page.add_folder(key, &value))
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        vec![Section::new(
            "Launcher",
            vec![
                toggle(
                    "Web suggestions",
                    self.reader(|s| s.web_suggestions),
                    self.desktop.bool_setter("search", "web_suggestions"),
                    "While on, what you type in the launcher is sent to Google to suggest searches",
                ),
                toggle(
                    "Websites from browser history",
                    self.reader(|s| s.browser_history),
                    self.desktop.bool_setter("search", "browser_history"),
                    "Read locally, only while the launcher is open",
                ),
            ],
        )]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (rebuilding, browsers, choices, adding, clearing) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![
            Section::new(
                "File index",
                vec![
                    items(
                        "Indexed folders",
                        self.reader(|s| s.indexed_folders),
                        self.list_setter("indexed_folders"),
                        None,
                        false,
                        "",
                    ),
                    text(
                        "Add an indexed folder",
                        always(String::new),
                        self.folder_adder("indexed_folders"),
                        "~/Projects",
                        "",
                    ),
                    items(
                        "Left out",
                        self.reader(|s| s.excluded_folders),
                        self.list_setter("excluded_folders"),
                        None,
                        false,
                        "",
                    ),
                    text(
                        "Leave a folder out",
                        always(String::new),
                        self.folder_adder("excluded_folders"),
                        "~/Private",
                        "",
                    ),
                    action("Rebuild the index", get(move || rebuilding.rebuild().map(Some)), "", false),
                ],
            ),
            Section::new(
                "Browsers",
                vec![
                    items(
                        "Browsers read",
                        self.reader(|s| s.browsers),
                        set(move |names: Vec<String>| browsers.set_browsers(names)),
                        Some(Rc::new(|b: &str| Ok(browser_name(b)))),
                        false,
                        "",
                    ),
                    choice(
                        "Read another browser",
                        get(move || choices.browser_choices()),
                        always(String::new),
                        set(move |name: String| adding.add_browser(&name)),
                        "",
                    ),
                ],
            ),
            Section::new(
                "History",
                vec![action(
                    "Clear usage history",
                    get(move || clearing.clear_usage().map(Some)),
                    "Results you opened often stop ranking higher",
                    true,
                )],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "privacy",
            "Search & privacy",
            "system-search-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::controls::Control;
    use crate::settings::personal::pages::appearance::tests::controls;
    use crate::settings::structure;

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _home) = structure::desktop();
        assert_eq!(structure::render(&Privacy::new(&desktop).spec()), structure::golden("privacy"));
    }

    #[test]
    fn folders_browsers_history_and_the_index() {
        let (desktop, home) = structure::desktop();
        std::fs::create_dir(home.path().join("Projects")).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(home.path().join("notes.txt"), "x").unwrap_or_else(|err| panic!("{err}"));
        let page = Privacy::new(&desktop);
        let found = controls(&page.spec());
        let Some(Control::Text(add)) = found.get("Add an indexed folder") else { panic!("no field") };
        assert_eq!((add.set)(" ~/Projects ".into()), Ok(()));
        assert_eq!((add.set)("~/Projects".into()), Ok(()));
        assert_eq!(desktop.load().map(|c| c.search.indexed_folders), Ok(vec!["~".into(), "~/Projects".into()]));
        for bad in ["Projects", "~/notes.txt", "~/Gone", "~nobody"] {
            assert_eq!(page.add_folder("excluded_folders", bad), Err(SettingError(format!("{bad} is not a folder"))));
        }
        assert_eq!(page.set_browsers(vec!["chromium".into()]), Ok(()));
        assert_eq!(page.browser_choices().map(|c| c.len()), Ok(BROWSERS.len()));
        let usage = desktop.dirs.state_dir().join(USAGE_FILE);
        std::fs::create_dir_all(desktop.dirs.state_dir()).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(&usage, "{}").unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(page.clear_usage(), Ok("Usage history cleared".to_owned()));
        assert!(!usage.exists());
        assert_eq!(
            page.rebuild(),
            Err(SettingError::new("the file index is not running (systemctl --user start neodesk-indexer)"))
        );
    }
}
