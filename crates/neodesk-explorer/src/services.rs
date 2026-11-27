// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What every File Explorer window shares in the one resident process: the pins and Favorites, the drives and
//! their letters, the undo history, the view settings and the file index's location. Windows subscribe to changes
//! (a pin added in one window shows in every sidebar; a drive plugged in shows everywhere, DRV-04).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::config;
use neodesk_core::paths::XdgDirs;
use neodesk_explorer_core::drives::{self, DriveInfo, LetterBook};
use neodesk_explorer_core::pins::Pins;

use crate::strings;
use crate::views::{DETAILS_DEFAULT, GRID_DEFAULT};

/// Something shared changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Pinned folders or Favorites.
    Pins,
    /// Drives came or went.
    Drives,
    /// A view setting (hidden items, dot files).
    View,
    /// The palette (Ctrl+Alt+T, THEME-02).
    Theme,
    /// The undo history.
    History,
    /// The Details or Grid size (VIEW-02, VIEW-05).
    Size,
}

/// Light or dark (Q2: dark by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Palette {
    /// Fluent's dark palette.
    Dark,
    /// Fluent's light palette.
    Light,
}

impl Palette {
    /// The palette called `name` in the config.
    fn named(name: &str) -> Self {
        if name == Self::Light.name() { Self::Light } else { Self::Dark }
    }

    /// Its name in the config.
    fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// The CSS class that selects it (`fluent.css`).
    #[must_use]
    pub fn class(self) -> &'static str {
        match self {
            Self::Dark => "fluent-dark",
            Self::Light => "fluent-light",
        }
    }
}

/// When one click opens an item (Files' `SingleClickOpenMode`, VIEW-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleClick {
    /// Two clicks always.
    Never,
    /// One tap of a finger; two clicks of a mouse (Files' default).
    OnlyForTouch,
    /// One click of a mouse or pen; two taps.
    OnlyForMouse,
    /// One click or tap.
    Always,
}

impl SingleClick {
    /// The mode called `name` in the config.
    fn named(name: &str) -> Self {
        match name {
            "never" => Self::Never,
            "only_for_mouse" => Self::OnlyForMouse,
            "always" => Self::Always,
            _ => Self::OnlyForTouch,
        }
    }

    /// Whether one click opens (`ShouldOpenWithSingleClick`): `touch` when it is a finger's.
    #[must_use]
    pub fn opens(self, touch: bool) -> bool {
        match self {
            Self::Always => true,
            Self::OnlyForMouse => !touch,
            Self::OnlyForTouch => touch,
            Self::Never => false,
        }
    }
}

/// When deleting asks first (Files' `DeleteConfirmationPolicies`, OPS-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteConfirmation {
    /// Always (Files' default).
    Always,
    /// Only before deleting for good (Shift+Delete, the Recycle Bin, or where there is no Recycle Bin).
    PermanentOnly,
    /// Never.
    Never,
}

impl DeleteConfirmation {
    fn named(name: &str) -> Self {
        match name {
            "permanent_only" => Self::PermanentOnly,
            "never" => Self::Never,
            _ => Self::Always,
        }
    }

    /// Whether to ask before a deletion that is `permanent` (`FilesystemHelpers.DeleteItemsAsync`).
    #[must_use]
    pub fn asks(self, permanent: bool) -> bool {
        match self {
            Self::Always => true,
            Self::PermanentOnly => permanent,
            Self::Never => false,
        }
    }
}

/// Follow `monitor`'s changes. GIO may report a change without a file (the Recycle Bin's monitor does, when the
/// bin changes as a whole), which gio-rs' typed `connect_changed` takes as never happening and aborts on; the signal
/// is read here with the file optional.
pub fn on_change(
    monitor: &gio::FileMonitor,
    changed: impl Fn(Option<gio::File>, Option<gio::File>, gio::FileMonitorEvent) + 'static,
) -> glib::SignalHandlerId {
    monitor.connect_closure(
        "changed",
        false,
        glib::closure_local!(move |_: gio::FileMonitor,
                                   file: Option<gio::File>,
                                   other: Option<gio::File>,
                                   event: gio::FileMonitorEvent| {
            changed(file, other, event);
        }),
    )
}

type Listener = Rc<dyn Fn(Change) -> glib::ControlFlow>;

/// How long the last listing or search took to show, from its start: its first items on screen and all of them
/// (AC-FILES-1-2, AC-FILES-1-5), in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shown {
    /// The first items drawn.
    pub first_ms: Option<f64>,
    /// Everything listed and drawn.
    pub complete_ms: Option<f64>,
    /// How many items.
    pub items: usize,
}

/// The built-in timings `neodesk-explorer`'s `stats` reports.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Timings {
    /// The last folder listed.
    pub listing: Shown,
    /// The last search.
    pub search: Shown,
}

/// The shared state.
pub struct Services {
    /// The user's folders.
    pub dirs: XdgDirs,
    /// Pinned folders and Favorites.
    pub pins: Pins,
    /// The drives present now.
    pub drives: RefCell<Vec<DriveInfo>>,
    letters: RefCell<LetterBook>,
    monitor: gio::VolumeMonitor,
    /// "Show hidden items" (Files' default: off).
    pub show_hidden: Cell<bool>,
    /// "Show dot files" (Q12: off).
    pub show_dot_files: Cell<bool>,
    /// The sidebar's sections that are folded, and hidden (`Is*SectionExpanded`, `Show*Section`), by name.
    pub sections: RefCell<(Vec<&'static str>, Vec<&'static str>)>,
    /// The status bar counts files and folders apart (`StatusBarItemCountFormat.FilesAndFolders`), or all items.
    pub count_files_and_folders: bool,
    /// A folder opened from elsewhere is a tab of the last window (`OpenTabInExistingInstance`).
    pub open_in_existing: bool,
    /// When one click opens a file (`OpenFilesWithSingleClick`) …
    pub open_files: SingleClick,
    /// … and a folder (`OpenFoldersWithSingleClick`).
    pub open_folders: SingleClick,
    /// When deleting asks first (`DeleteConfirmationPolicy`).
    pub delete_confirmation: DeleteConfirmation,
    /// The Details size (`DetailsViewSize`), an index of `views::DETAILS_SIZES` …
    pub details_size: Cell<usize>,
    /// … and the Grid's (`GridViewSize`), of `views::GRID_WIDTHS`: every window's.
    pub grid_size: Cell<usize>,
    /// The palette.
    pub palette: Cell<Palette>,
    /// The undo history (OPS-05).
    pub history: RefCell<neodesk_explorer_core::history::History>,
    /// The file index (`neodesk-indexer`'s database) and its rules, when the config can be read.
    pub index: Option<(PathBuf, neodesk_indexer::walker::Rules)>,
    /// NeoDesk's config (accent, wallpaper).
    pub config: RefCell<config::Config>,
    /// The last listing's and search's timings.
    pub timings: Cell<Timings>,
    /// A problem found while starting (a garbled state file): shown once, never fatal.
    pub problems: RefCell<Vec<String>>,
    listeners: RefCell<Vec<Listener>>,
    watches: RefCell<Vec<gio::FileMonitor>>,
}

impl Services {
    /// Read everything shared; nothing here is fatal (a missing or garbled file is reported and replaced).
    #[must_use]
    pub fn new(dirs: XdgDirs) -> Rc<Self> {
        let mut problems = Vec::new();
        let cfg = match config::load(&dirs.config_file()) {
            Ok(cfg) => cfg,
            Err(err) => {
                problems.push(err.to_string());
                config::Config::default()
            }
        };
        let letters = LetterBook::open(&dirs).unwrap_or_else(|err| {
            problems.push(format!("drive letters: {err}"));
            LetterBook::empty(dirs.state_home.join("neodesk/explorer/drive-letters"))
        });
        if let Some(problem) = &letters.problem {
            problems.push(format!("{problem}; the drive letters start afresh"));
        }
        let index = neodesk_indexer::walker::rules_from(&cfg, &dirs.home)
            .ok()
            .map(|rules| (dirs.cache_dir().join(neodesk_indexer::store::DB_NAME), rules));
        let services = Rc::new(Self {
            pins: first_run(Pins::of(&dirs)),
            drives: RefCell::default(),
            letters: RefCell::new(letters),
            monitor: gio::VolumeMonitor::get(),
            show_hidden: Cell::new(cfg.explorer.show_hidden_items),
            show_dot_files: Cell::new(cfg.explorer.show_dot_files),
            sections: RefCell::new(sections_of(&cfg.explorer)),
            count_files_and_folders: cfg.explorer.status_bar_item_count == "files_and_folders",
            open_in_existing: cfg.explorer.open_tab_in_existing_window,
            open_files: SingleClick::named(&cfg.explorer.open_files_with_single_click),
            open_folders: SingleClick::named(&cfg.explorer.open_folders_with_single_click),
            delete_confirmation: DeleteConfirmation::named(&cfg.explorer.delete_confirmation),
            details_size: Cell::new(size_index(
                config::DETAILS_VIEW_SIZES,
                &cfg.explorer.details_view_size,
                DETAILS_DEFAULT,
            )),
            grid_size: Cell::new(size_index(config::GRID_VIEW_SIZES, &cfg.explorer.grid_view_size, GRID_DEFAULT)),
            palette: Cell::new(Palette::named(&cfg.explorer.theme)),
            history: RefCell::default(),
            index,
            config: RefCell::new(cfg),
            timings: Cell::default(),
            problems: RefCell::new(problems),
            listeners: RefCell::default(),
            watches: RefCell::default(),
            dirs,
        });
        services.refresh_drives();
        Self::follow(&services);
        services
    }

    fn follow(this: &Rc<Self>) {
        for signal in
            ["mount-added", "mount-removed", "mount-changed", "volume-added", "volume-removed", "volume-changed"]
        {
            let weak = Rc::downgrade(this);
            this.monitor.connect_local(signal, false, move |_| {
                if let Some(services) = weak.upgrade() {
                    services.refresh_drives();
                    services.notify(Change::Drives);
                }
                None
            });
        }
        for path in [this.pins.bookmarks.clone(), this.pins.favorites.clone()] {
            let Ok(watch) =
                gio::File::for_path(&path).monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            else {
                continue;
            };
            let weak = Rc::downgrade(this);
            on_change(&watch, move |_, _, event| {
                if matches!(
                    event,
                    gio::FileMonitorEvent::ChangesDoneHint
                        | gio::FileMonitorEvent::Deleted
                        | gio::FileMonitorEvent::Created
                ) && let Some(services) = weak.upgrade()
                {
                    services.notify(Change::Pins);
                }
            });
            this.watches.borrow_mut().push(watch);
        }
    }

    /// Change the palette, remembered for the next start (THEME-02).
    pub fn set_palette(&self, palette: Palette) {
        self.palette.set(palette);
        self.remember("theme", &config::Value::Str(palette.name().to_owned()));
        self.notify(Change::Theme);
    }

    /// Show items with the Hidden attribute or not (Ctrl+H), remembered for the next start.
    pub fn set_show_hidden(&self, shown: bool) {
        self.show_hidden.set(shown);
        self.remember("show_hidden_items", &config::Value::Bool(shown));
        self.notify(Change::View);
    }

    /// Show dot files or not, remembered for the next start.
    pub fn set_show_dot_files(&self, shown: bool) {
        self.show_dot_files.set(shown);
        self.remember("show_dot_files", &config::Value::Bool(shown));
        self.notify(Change::View);
    }

    /// Give the Details layout the size `size` (an index of `views::DETAILS_SIZES`), in every window, remembered.
    pub fn set_details_size(&self, size: usize) {
        if let Some(name) = config::DETAILS_VIEW_SIZES.get(size).filter(|_| size != self.details_size.get()) {
            self.details_size.set(size);
            self.remember("details_view_size", &config::Value::Str((*name).to_owned()));
            self.notify(Change::Size);
        }
    }

    /// Give the Grid layout the size `size` (an index of `views::GRID_WIDTHS`), in every window, remembered.
    pub fn set_grid_size(&self, size: usize) {
        if let Some(name) = config::GRID_VIEW_SIZES.get(size).filter(|_| size != self.grid_size.get()) {
            self.grid_size.set(size);
            self.remember("grid_view_size", &config::Value::Str((*name).to_owned()));
            self.notify(Change::Size);
        }
    }

    /// Fold or open the sidebar's section `name` in every window, remembered (`Is*SectionExpanded`).
    pub fn set_folded(&self, name: &'static str, folded: bool) {
        let Some((_, key, _)) = SECTIONS.iter().find(|(n, _, _)| *n == name) else { return };
        let mut sections = self.sections.borrow_mut();
        sections.0.retain(|n| *n != name);
        if folded {
            sections.0.push(name);
        }
        drop(sections);
        self.remember(key, &config::Value::Bool(!folded));
        self.notify(Change::Pins);
    }

    /// Hide the sidebar's section `name` ("Hide {0} section"; Settings shows it again: `Show*Section`).
    pub fn hide_section(&self, name: &'static str) {
        let Some((_, _, key)) = SECTIONS.iter().find(|(n, _, _)| *n == name) else { return };
        self.sections.borrow_mut().1.push(name);
        self.remember(key, &config::Value::Bool(false));
        self.notify(Change::Pins);
    }

    /// Keep a choice in the config's `[explorer]` (as it is on disk now: Settings may have changed the rest). A config
    /// that cannot be read is left as it is.
    fn remember(&self, key: &str, value: &config::Value) {
        let path = self.dirs.config_file();
        let kept = config::load(&path)
            .and_then(|cfg| cfg.with_value("explorer", key, value))
            .map_err(|err| err.to_string())
            .and_then(|cfg| config::write(&cfg, &path).map_err(|err| err.to_string()));
        if let Err(err) = kept {
            glib::g_warning!("neodesk-explorer", "[explorer] {key} is not remembered: {err}");
        }
    }

    /// List the drives again (and keep their letters).
    pub fn refresh_drives(&self) {
        let mut book = self.letters.borrow_mut();
        let found = drives::discover(&self.monitor, &mut book);
        if let Err(err) = book.save() {
            self.problems.borrow_mut().push(format!("drive letters could not be saved: {err}"));
        }
        self.drives.replace(found);
    }

    /// Be told about changes, until `listener` says that what it told is gone.
    pub fn listen(&self, listener: impl Fn(Change) -> glib::ControlFlow + 'static) {
        self.listeners.borrow_mut().push(Rc::new(listener));
    }

    /// Tell everyone about a change.
    pub fn notify(&self, change: Change) {
        // listeners may register more (a new window): call a snapshot
        let told = self.listeners.borrow().clone();
        for listener in told {
            if listener(change).is_break() {
                self.listeners.borrow_mut().retain(|l| !Rc::ptr_eq(l, &listener));
            }
        }
    }

    /// The accent (Q3: the NeoDesk theme's accent).
    #[must_use]
    pub fn accent(&self) -> String {
        neodesk_core::theme::model::builtin(&self.config.borrow().appearance.theme)
            .or_else(|_| neodesk_core::theme::model::builtin("rose-gold"))
            .map_or_else(|_| "#0078D4".to_owned(), |theme| theme.accent.hex())
    }

    /// The file index to ask for a search under `folder`, when the index covers it.
    #[must_use]
    pub fn index_for(&self, folder: &std::path::Path) -> Option<PathBuf> {
        let (db, rules) = self.index.as_ref()?;
        neodesk_explorer_core::search::indexed(folder, rules).then(|| db.clone())
    }
}

/// Where `name` is in `names` (a size's place in Files' order), or `default`.
fn size_index(names: &[&str], name: &str, default: usize) -> usize {
    names.iter().position(|n| *n == name).unwrap_or(default)
}

/// The sidebar's sections: name, the key that says it is open, the key that says it is shown.
const SECTIONS: [(&str, &str, &str); 3] = [
    (strings::PINNED, "pinned_section_expanded", "show_pinned_section"),
    (strings::FAVORITES, "favorites_section_expanded", "show_favorites_section"),
    (strings::DRIVES, "drives_section_expanded", "show_drives_section"),
];

/// The sections folded and hidden, as `[explorer]` says.
fn sections_of(cfg: &config::ExplorerConfig) -> (Vec<&'static str>, Vec<&'static str>) {
    let expanded = [cfg.pinned_section_expanded, cfg.favorites_section_expanded, cfg.drives_section_expanded];
    let shown = [cfg.show_pinned_section, cfg.show_favorites_section, cfg.show_drives_section];
    let names = SECTIONS.map(|(name, _, _)| name);
    let pick = |flags: [bool; 3]| names.iter().zip(flags).filter(|(_, on)| !on).map(|(n, _)| *n).collect();
    (pick(expanded), pick(shown))
}

/// Windows' Quick access defaults (FIRST-01): Desktop, Downloads, Documents, Pictures, Music and Videos, each the
/// user's folder (`user-dirs.dirs`) or the home's folder of that name.
const DEFAULT_PINS: [(glib::UserDirectory, &str); 6] = [
    (glib::UserDirectory::Desktop, "Desktop"),
    (glib::UserDirectory::Downloads, "Downloads"),
    (glib::UserDirectory::Documents, "Documents"),
    (glib::UserDirectory::Pictures, "Pictures"),
    (glib::UserDirectory::Music, "Music"),
    (glib::UserDirectory::Videos, "Videos"),
];

/// `pins`, with the default folders pinned on File Explorer's first run.
fn first_run(pins: Pins) -> Pins {
    let home = glib::home_dir();
    let folders: Vec<PathBuf> = DEFAULT_PINS
        .iter()
        .map(|(dir, name)| glib::user_special_dir(*dir).filter(|d| *d != home).unwrap_or_else(|| home.join(name)))
        .collect();
    if let Err(err) = pins.pin_defaults_once(&folders) {
        glib::g_warning!("neodesk-explorer", "the default folders are not pinned: {err}");
    }
    pins
}
