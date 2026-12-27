// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What every File Explorer window shares in the one resident process: the pins and Favorites, the drives and
//! their letters, the undo history, the settings and the file index's location. Windows subscribe to changes
//! (a pin added in one window shows in every sidebar; a drive plugged in shows everywhere, DRV-04).
//!
//! The settings are `[explorer]` of NeoDesk's config (Q8): Settings and the keys change them through
//! [`Services::set_option`], which writes the file; the file is followed, so a change made there by hand or by NeoDesk
//! (its theme's accent, the wallpaper Mica is made from: THEME-04) takes effect in every window at once.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::config;
use neodesk_core::paths::XdgDirs;
use neodesk_core::restrictions::AccountRestrictions;
use neodesk_explorer_core::drives::{self, DriveInfo, DriveKind, LetterBook};
use neodesk_explorer_core::operations::Touched;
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
    /// Free/used space on one or more drives changed (e.g. after Delete, Empty Recycle Bin, Copy, or Move; `H239`).
    DriveUsage,
    /// A view setting (hidden items, dot files).
    View,
    /// The palette (Ctrl+Alt+T, THEME-02).
    Theme,
    /// The undo history.
    History,
    /// The Details or Grid size (VIEW-02, VIEW-05).
    Size,
    /// A setting of `[explorer]` (Settings, or the config file changed).
    Options,
    /// NeoDesk's look that File Explorer takes: its theme's accent (Q3) and the wallpaper (Q4).
    Look,
    /// The sidebar beside the content shows names or only icons (`sidebar_expanded`, SB-02).
    Sidebar,
}

/// What `[explorer] theme` asks for (SET-APP-01, THEME-02, Q2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    /// "Use system setting": the desktop's colour-scheme preference.
    System,
    /// Fluent's light palette.
    Light,
    /// Fluent's dark palette.
    Dark,
}

impl ThemeMode {
    /// The mode called `name` in the config.
    #[must_use]
    pub fn named(name: &str) -> Self {
        match name {
            "default" => Self::System,
            "light" => Self::Light,
            _ => Self::Dark,
        }
    }

    /// Its name in the config.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "default",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The palette shown, the desktop preferring a light (`Some(true)`), a dark (`Some(false)`) or no colour scheme.
    /// With no preference File Explorer is dark, its own default (Q2: the desktop is dark).
    #[must_use]
    pub fn palette(self, desktop_light: Option<bool>) -> Palette {
        match (self, desktop_light) {
            (Self::Light, _) | (Self::System, Some(true)) => Palette::Light,
            (Self::Dark | Self::System, _) => Palette::Dark,
        }
    }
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
    /// The CSS class that selects it (`fluent.css`).
    #[must_use]
    pub fn class(self) -> &'static str {
        match self {
            Self::Dark => "fluent-dark",
            Self::Light => "fluent-light",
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
type TouchListener = Rc<dyn Fn(&Touched) -> glib::ControlFlow>;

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
    /// The palette shown.
    pub palette: Cell<Palette>,
    /// The desktop's colour-scheme preference: light, dark, or none (GTK's `gtk-interface-color-scheme`).
    desktop_light: Cell<Option<bool>>,
    /// The undo history (OPS-05).
    pub history: RefCell<neodesk_explorer_core::history::History>,
    /// The file index (`neodesk-indexer`'s database) and its rules, when the config can be read.
    pub index: Option<(PathBuf, neodesk_indexer::walker::Rules)>,
    /// NeoDesk's config (accent, wallpaper).
    pub config: RefCell<config::Config>,
    /// The last listing's and search's timings.
    pub timings: Cell<Timings>,
    /// How many times `items-changed` left window focus on a removed (unrooted) row (0 when `rescue_focus` runs).
    pub orphaned_focus: Cell<u64>,
    /// A problem found while starting (a garbled state file): shown once, never fatal.
    pub problems: RefCell<Vec<String>>,
    /// Each folder's own layout and sort (VIEW-09), when its database can be opened.
    pub layouts: Option<neodesk_explorer_core::layouts::Book>,
    /// The tabs kept for a crash and the next start (WIN-08, SET-GEN-03), written off the GTK thread.
    pub session: crate::session::Keeper,
    listeners: RefCell<Vec<Listener>>,
    touch_listeners: RefCell<Vec<TouchListener>>,
    watches: RefCell<Vec<gio::FileMonitor>>,
    drives_refresh_pending: Cell<bool>,
    automount_attempted: RefCell<std::collections::HashSet<String>>,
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
        let layouts = neodesk_explorer_core::layouts::Book::open(&dirs.state_home)
            .map_err(|err| problems.push(format!("folder layouts: {err}; each folder takes the defaults")))
            .ok();
        let services = Rc::new(Self {
            pins: first_run(Pins::of(&dirs)),
            drives: RefCell::default(),
            letters: RefCell::new(letters),
            monitor: gio::VolumeMonitor::get(),
            show_hidden: Cell::new(cfg.explorer.show_hidden_items),
            show_dot_files: Cell::new(cfg.explorer.show_dot_files),
            sections: RefCell::new(sections_of(&cfg.explorer)),
            palette: Cell::new(ThemeMode::named(&cfg.explorer.theme).palette(None)),
            desktop_light: Cell::default(),
            history: RefCell::default(),
            index,
            config: RefCell::new(cfg),
            timings: Cell::default(),
            orphaned_focus: Cell::new(0),
            problems: RefCell::new(problems),
            layouts,
            session: crate::session::Keeper::new(&dirs.state_home),
            listeners: RefCell::default(),
            touch_listeners: RefCell::default(),
            watches: RefCell::default(),
            drives_refresh_pending: Cell::new(false),
            automount_attempted: RefCell::default(),
            dirs,
        });
        crate::display::set(&services.config.borrow().explorer);
        services.refresh_drives();
        Self::follow(&services);
        Self::follow_config(&services);
        Self::follow_onedrive(&services);
        let weak = Rc::downgrade(&services);
        glib::idle_add_local_once(move || {
            if let Some(services) = weak.upgrade() {
                services.automount_connected_volumes();
            }
        });
        services
    }

    /// Current live Microsoft `OneDrive` sync status (`H86`).
    #[must_use]
    pub fn onedrive_status(&self) -> neodesk_services::onedrive::OneDriveStatus {
        neodesk_services::onedrive::read_status(&self.dirs)
    }

    /// Canonical `file://` URI for the user's local `OneDrive` root (`~/OneDrive`).
    #[must_use]
    pub fn onedrive_uri(&self) -> String {
        let root = neodesk_services::onedrive::load_config(&self.dirs).resolved_root(&self.dirs);
        gio::File::for_path(root).uri().to_string()
    }

    /// Additional active cloud storage & backup roots present in `$HOME` (`iCloud Drive`, Dropbox, etc., `H137`).
    #[must_use]
    pub fn extra_cloud_roots(&self) -> Vec<neodesk_services::onedrive::CloudRoot> {
        neodesk_services::onedrive::discover_extra_cloud_roots(&self.dirs.home)
    }

    /// Watch `$XDG_STATE_HOME/neodesk/onedrive-status.json` so Sidebar & Home sync badges refresh live.
    fn follow_onedrive(this: &Rc<Self>) {
        let state_file = neodesk_services::onedrive::status_path(&this.dirs);
        if let Some(parent) = state_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(watch) =
            gio::File::for_path(state_file).monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        else {
            return;
        };
        let weak = Rc::downgrade(this);
        on_change(&watch, move |_, _, event| {
            if matches!(
                event,
                gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::Renamed
                    | gio::FileMonitorEvent::MovedIn
            ) && let Some(services) = weak.upgrade()
            {
                services.notify(Change::Drives);
            }
        });
        this.watches.borrow_mut().push(watch);
    }

    /// Follow the config file: a change made to it elsewhere (by hand, by NeoDesk's Settings or theme) is taken.
    fn follow_config(this: &Rc<Self>) {
        let Ok(watch) = gio::File::for_path(this.dirs.config_file())
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        else {
            return;
        };
        let weak = Rc::downgrade(this);
        on_change(&watch, move |_, _, event| {
            if matches!(
                event,
                gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::Renamed
                    | gio::FileMonitorEvent::MovedIn
            ) && let Some(services) = weak.upgrade()
            {
                services.reload();
            }
        });
        this.watches.borrow_mut().push(watch);
    }

    /// Take the config file as it is now. A file that cannot be read leaves the settings as they are (and says why).
    fn reload(&self) {
        let cfg = match config::load(&self.dirs.config_file()) {
            Ok(cfg) => cfg,
            Err(err) => {
                glib::g_warning!("neodesk-explorer", "the config is not taken: {err}");
                return;
            }
        };
        let old = self.config.replace(cfg.clone());
        let look = old.appearance != cfg.appearance || old.wallpaper != cfg.wallpaper;
        if old.explorer != cfg.explorer {
            self.options_changed(&old.explorer, &cfg.explorer);
        }
        if look {
            self.notify(Change::Look);
        }
    }

    /// `[explorer]` is `now` where it was `before`: tell what changed.
    fn options_changed(&self, before: &config::ExplorerConfig, now: &config::ExplorerConfig) {
        crate::display::set(now);
        let sections = sections_of(now);
        if *self.sections.borrow() != sections {
            self.sections.replace(sections);
            self.notify(Change::Pins);
        }
        self.show_hidden.set(now.show_hidden_items);
        self.show_dot_files.set(now.show_dot_files);
        // a size alone (the Layout flyout's slider, Ctrl+plus) makes the views again, without listing anew
        let sized =
            |options: &config::ExplorerConfig| (options.details_view_size.clone(), options.grid_view_size.clone());
        let mut the_rest = (before.clone(), now.clone());
        (the_rest.0.details_view_size, the_rest.0.grid_view_size) = sized(now);
        // nor does a Home widget folded or opened by a click there
        the_rest.0.quick_access_widget_expanded = now.quick_access_widget_expanded;
        the_rest.0.drives_widget_expanded = now.drives_widget_expanded;
        the_rest.0.favorites_widget_expanded = now.favorites_widget_expanded;
        // nor do the default columns' widths and order: a folder takes them when it is gone to, as in Files
        the_rest.0.name_column_width = now.name_column_width;
        the_rest.0.date_modified_column_width = now.date_modified_column_width;
        the_rest.0.type_column_width = now.type_column_width;
        the_rest.0.size_column_width = now.size_column_width;
        the_rest.0.date_deleted_column_width = now.date_deleted_column_width;
        the_rest.0.original_path_column_width = now.original_path_column_width;
        the_rest.0.path_column_width = now.path_column_width;
        the_rest.0.column_order.clone_from(&now.column_order);
        // nor does the sidebar made compact or expanded: only the sidebars change
        the_rest.0.sidebar_expanded = now.sidebar_expanded;
        if before.sidebar_expanded != now.sidebar_expanded {
            self.notify(Change::Sidebar);
        }
        if sized(before) != sized(now) {
            self.notify(Change::Size);
        }
        if the_rest.0 != the_rest.1 {
            self.notify(Change::Options);
        }
        if before.show_hidden_items != now.show_hidden_items || before.show_dot_files != now.show_dot_files {
            self.notify(Change::View);
        }
        if before.theme != now.theme {
            self.show_palette();
        }
    }

    /// The settings (`[explorer]`).
    #[must_use]
    pub fn options(&self) -> std::cell::Ref<'_, config::ExplorerConfig> {
        std::cell::Ref::map(self.config.borrow(), |cfg| &cfg.explorer)
    }

    /// Change a setting at once, in every window, and keep it in the config for the next start.
    pub fn set_option(&self, key: &str, value: &config::Value) {
        self.set_options(&[(key, value.clone())]);
    }

    /// Change settings together (each window follows once), and keep them in the config for the next start.
    pub fn set_options(&self, settings: &[(&str, config::Value)]) {
        let before = self.options().clone();
        let mut checked = self.config.borrow().clone();
        for (key, value) in settings {
            match checked.with_value("explorer", key, value) {
                Ok(next) => checked = next,
                Err(err) => {
                    glib::g_warning!("neodesk-explorer", "[explorer] {key}: {err}");
                    return;
                }
            }
        }
        self.config.replace(checked);
        self.remember(settings);
        let now = self.options().clone();
        if before != now {
            self.options_changed(&before, &now);
        }
    }

    /// The status bar counts files and folders apart (`StatusBarItemCountFormat.FilesAndFolders`), or all items.
    #[must_use]
    pub fn count_files_and_folders(&self) -> bool {
        self.options().status_bar_item_count == config::ITEM_COUNT_FORMATS[1]
    }

    /// A folder opened from elsewhere is a tab of the last window (`OpenTabInExistingInstance`).
    #[must_use]
    pub fn open_in_existing(&self) -> bool {
        self.options().open_tab_in_existing_window
    }

    /// The theme setting.
    #[must_use]
    pub fn theme_mode(&self) -> ThemeMode {
        ThemeMode::named(&self.options().theme)
    }

    /// The desktop prefers a light (`Some(true)`) or a dark colour scheme, or has no preference.
    pub fn set_desktop_scheme(&self, light: Option<bool>) {
        if self.desktop_light.replace(light) != light {
            self.show_palette();
        }
    }

    /// Show the palette the theme setting and the desktop make.
    fn show_palette(&self) {
        let palette = self.theme_mode().palette(self.desktop_light.get());
        if self.palette.replace(palette) != palette {
            self.notify(Change::Theme);
        }
    }

    fn follow(this: &Rc<Self>) {
        let weak = Rc::downgrade(this);
        this.monitor.connect_mount_added(move |_, mount| {
            if let Some(services) = weak.upgrade()
                && let Some(dev) = mount.volume().and_then(|v| v.identifier("unix-device"))
            {
                services.automount_attempted.borrow_mut().insert(dev.to_string());
            }
        });
        let weak = Rc::downgrade(this);
        this.monitor.connect_volume_removed(move |_, volume| {
            if let Some(services) = weak.upgrade()
                && let Some(dev) = volume.identifier("unix-device")
            {
                services.automount_attempted.borrow_mut().remove(dev.as_str());
            }
        });
        for signal in ["volume-added", "volume-changed"] {
            let weak = Rc::downgrade(this);
            this.monitor.connect_local(signal, false, move |_| {
                if let Some(services) = weak.upgrade() {
                    services.automount_connected_volumes();
                }
                None
            });
        }
        for signal in
            ["mount-added", "mount-removed", "mount-changed", "volume-added", "volume-removed", "volume-changed"]
        {
            let weak = Rc::downgrade(this);
            this.monitor.connect_local(signal, false, move |_| {
                if let Some(services) = weak.upgrade()
                    && !services.drives_refresh_pending.replace(true)
                {
                    let deferred = Rc::downgrade(&services);
                    glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
                        if let Some(services) = deferred.upgrade() {
                            services.drives_refresh_pending.set(false);
                            services.refresh_drives();
                            services.notify(Change::Drives);
                        }
                    });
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

    /// Ctrl+Alt+T (`ToggleAppThemeAction`): the other of light and dark, from the palette shown, as a choice of its own.
    pub fn toggle_palette(&self) {
        let next = if self.palette.get() == Palette::Dark { ThemeMode::Light } else { ThemeMode::Dark };
        self.set_option("theme", &config::Value::Str(next.name().to_owned()));
    }

    /// Show items with the Hidden attribute or not (Ctrl+H), remembered for the next start.
    pub fn set_show_hidden(&self, shown: bool) {
        self.set_option("show_hidden_items", &config::Value::Bool(shown));
    }

    /// The Details size (`DetailsViewSize`), an index of `views::DETAILS_SIZES`: every window's.
    #[must_use]
    pub fn details_size(&self) -> usize {
        size_index(config::EXPLORER_DETAILS_SIZES, &self.options().details_view_size, DETAILS_DEFAULT)
    }

    /// The Grid size (`GridViewSize`), an index of `views::GRID_WIDTHS`: every window's.
    #[must_use]
    pub fn grid_size(&self) -> usize {
        size_index(config::EXPLORER_GRID_SIZES, &self.options().grid_view_size, GRID_DEFAULT)
    }

    /// Give the Details layout the size `size` (an index of `views::DETAILS_SIZES`), in every window, remembered.
    pub fn set_details_size(&self, size: usize) {
        if let Some(name) = config::EXPLORER_DETAILS_SIZES.get(size) {
            self.set_option("details_view_size", &config::Value::Str((*name).to_owned()));
        }
    }

    /// Give the Grid layout the size `size` (an index of `views::GRID_WIDTHS`), in every window, remembered.
    pub fn set_grid_size(&self, size: usize) {
        if let Some(name) = config::EXPLORER_GRID_SIZES.get(size) {
            self.set_option("grid_view_size", &config::Value::Str((*name).to_owned()));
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
        self.remember(&[(key, config::Value::Bool(!folded))]);
        self.notify(Change::Pins);
    }

    /// Hide the sidebar's section `name` ("Hide {0} section"; Settings shows it again: `Show*Section`).
    pub fn hide_section(&self, name: &'static str) {
        let Some((_, _, key)) = SECTIONS.iter().find(|(n, _, _)| *n == name) else { return };
        self.sections.borrow_mut().1.push(name);
        self.remember(&[(key, config::Value::Bool(false))]);
        self.notify(Change::Pins);
    }

    /// Keep a choice in the config's `[explorer]` (as it is on disk now: Settings may have changed the rest). A config
    /// that cannot be read is left as it is.
    fn remember(&self, settings: &[(&str, config::Value)]) {
        for (key, value) in settings {
            let changed = self.config.borrow().with_value("explorer", key, value);
            if let Ok(changed) = changed {
                self.config.replace(changed);
            }
        }
        let path = self.dirs.config_file();
        let kept = config::load(&path).map_err(|err| err.to_string()).and_then(|mut cfg| {
            for (key, value) in settings {
                cfg = cfg.with_value("explorer", key, value).map_err(|err| format!("{key}: {err}"))?;
            }
            config::write(&cfg, &path).map_err(|err| err.to_string())
        });
        if let Err(err) = kept {
            glib::g_warning!("neodesk-explorer", "[explorer] settings are not remembered: {err}");
        }
    }

    /// Belt-and-suspenders automounter when running standalone without `neodesk-shell` (`neodesk-warm.service`).
    /// When `neodesk-warm.sock` is present, `neodesk-shell`'s `DriveManager` is the single authoritative automounter
    /// so the two services never race `udisksd` with duplicate `Mount` calls (`H210`, `H211`).
    fn automount_connected_volumes(&self) {
        if self.dirs.runtime_dir.as_ref().is_some_and(|rt| rt.join("neodesk-warm.sock").exists()) {
            return;
        }
        let policy = AccountRestrictions::load_current_user();
        if policy.enabled && (!policy.files.allow_external_drives || !policy.hardware.allow_usb_storage) {
            return;
        }
        for volume in self.monitor.volumes() {
            if volume.get_mount().is_some() || !volume.can_mount() {
                continue;
            }
            let Some(dev) = volume.identifier("unix-device").map(|s| s.to_string()) else {
                continue;
            };
            let props = read_udev_props(Path::new(&dev));
            let hint_ignore = props.get("UDISKS_IGNORE").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let label = volume.name().to_string();
            if neodesk_core::drives::is_hidden_partition(
                props.get("ID_FS_TYPE").map(String::as_str),
                props.get("ID_PART_ENTRY_TYPE").map(String::as_str),
                props.get("ID_FS_LABEL").map(String::as_str).or(Some(label.as_str())),
                None,
                hint_ignore,
            ) {
                continue;
            }
            if !self.automount_attempted.borrow_mut().insert(dev) {
                continue;
            }
            volume.mount(gio::MountMountFlags::NONE, None::<&gio::MountOperation>, gio::Cancellable::NONE, |_| {});
        }
    }

    /// List the drives again (and keep their letters); returns `true` when the drive list changed.
    pub fn refresh_drives(&self) -> bool {
        let mut book = self.letters.borrow_mut();
        let policy = AccountRestrictions::load_current_user();
        let found = filter_drives_for_restrictions(drives::discover(&self.monitor, &mut book), &policy);
        if let Err(err) = book.save() {
            self.problems.borrow_mut().push(format!("drive letters could not be saved: {err}"));
        }
        let changed = *self.drives.borrow() != found;
        self.drives.replace(found);
        changed
    }

    /// Be told about changes, until `listener` says that what it told is gone.
    pub fn listen(&self, listener: impl Fn(Change) -> glib::ControlFlow + 'static) {
        self.listeners.borrow_mut().push(Rc::new(listener));
    }

    /// Be told what each operation of this program changed (`operations::Touched`), until `listener` breaks.
    pub fn listen_touched(&self, listener: impl Fn(&Touched) -> glib::ControlFlow + 'static) {
        self.touch_listeners.borrow_mut().push(Rc::new(listener));
    }

    /// Tell every open folder what an operation changed: each re-reads the items it lists that this covers (a
    /// subfolder's date after a paste into it, which no folder's monitor reports).
    pub fn touched(&self, touched: &Touched) {
        let told = self.touch_listeners.borrow().clone();
        for listener in told {
            if listener(touched).is_break() {
                self.touch_listeners.borrow_mut().retain(|l| !Rc::ptr_eq(l, &listener));
            }
        }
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
            .or_else(|_| neodesk_core::theme::model::builtin("slate"))
            .map_or_else(|_| "#0078D4".to_owned(), |theme| theme.accent.hex())
    }

    /// The file index to ask for a search under `folder`, when the index covers it.
    #[must_use]
    pub fn index_for(&self, folder: &Path) -> Option<PathBuf> {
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

/// NeoDesk Quick access defaults (FIRST-01): Desktop, Downloads, Documents, Pictures, Music, Videos, and Saved Games,
/// each resolved from the user's XDG `user-dirs.dirs` or standard home directory.
const DEFAULT_PINS: [(glib::UserDirectory, &str); 6] = [
    (glib::UserDirectory::Desktop, "Desktop"),
    (glib::UserDirectory::Downloads, "Downloads"),
    (glib::UserDirectory::Documents, "Documents"),
    (glib::UserDirectory::Pictures, "Pictures"),
    (glib::UserDirectory::Music, "Music"),
    (glib::UserDirectory::Videos, "Videos"),
];

/// Pin the standard user directories that exist on first run into File Explorer's Quick access / Pinned section.
fn first_run(pins: Pins) -> Pins {
    let home = glib::home_dir();
    let mut folders: Vec<PathBuf> = DEFAULT_PINS
        .iter()
        .map(|(dir, name)| glib::user_special_dir(*dir).filter(|d| *d != home).unwrap_or_else(|| home.join(name)))
        .collect();
    folders.push(home.join("Saved Games"));
    if let Err(err) = pins.pin_defaults_once(&folders) {
        glib::g_warning!("neodesk-explorer", "the default folders are not pinned: {err}");
    }
    pins
}

fn read_udev_props(dev_path: &Path) -> std::collections::BTreeMap<String, String> {
    use std::os::unix::fs::MetadataExt;
    let mut map = std::collections::BTreeMap::new();
    let Ok(meta) = std::fs::metadata(dev_path) else {
        return map;
    };
    let rdev = meta.rdev();
    if rdev == 0 {
        return map;
    }
    let maj = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff);
    let min = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    let Ok(text) = std::fs::read_to_string(format!("/run/udev/data/b{maj}:{min}")) else {
        return map;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("E:")
            && let Some((k, v)) = rest.split_once('=')
        {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

/// Whether `drive` is visible and accessible under `policy`.
///
/// The root filesystem (`/`) always stays accessible; removable drives, connected devices, and mounts
/// under `/run/media`, `/media`, or `/mnt` are hidden when external drives or USB storage are disabled.
#[must_use]
pub fn drive_allowed_by_policy(drive: &DriveInfo, policy: &AccountRestrictions) -> bool {
    if !policy.enabled {
        return true;
    }
    if drive.mount_point.as_deref() == Some(Path::new("/")) {
        return true;
    }
    let external_blocked = !policy.files.allow_external_drives || !policy.hardware.allow_usb_storage;
    if external_blocked && matches!(drive.kind, DriveKind::Removable | DriveKind::Device) {
        return false;
    }
    if let Some(mp) = drive.mount_point.as_deref() {
        if external_blocked && (mp.starts_with("/run/media") || mp.starts_with("/media") || mp.starts_with("/mnt")) {
            return false;
        }
        if !is_path_permitted(policy, mp) {
            return false;
        }
    }
    true
}

/// Filter `drives` according to `policy` so blocked external drives never appear in Sidebar or Home.
#[must_use]
pub fn filter_drives_for_restrictions(drives: Vec<DriveInfo>, policy: &AccountRestrictions) -> Vec<DriveInfo> {
    if !policy.enabled {
        return drives;
    }
    drives.into_iter().filter(|d| drive_allowed_by_policy(d, policy)).collect()
}

/// Whether `path` (and its canonical symlink target, if resolvable) is permitted by `policy`.
#[must_use]
pub fn is_path_permitted(policy: &AccountRestrictions, path: &Path) -> bool {
    if !policy.enabled {
        return true;
    }
    if !policy.is_path_allowed(path) {
        return false;
    }
    if let Ok(canon) = std::fs::canonicalize(path)
        && !policy.is_path_allowed(&canon)
    {
        return false;
    }
    true
}

/// User-facing banner message shown when File Explorer blocks navigation or file access under `policy`.
#[must_use]
pub fn restriction_denied_message(path: &Path, policy: &AccountRestrictions) -> String {
    let external_mount = |p: &Path| p.starts_with("/run/media") || p.starts_with("/media") || p.starts_with("/mnt");
    let is_external = external_mount(path) || std::fs::canonicalize(path).is_ok_and(|c| external_mount(&c));
    if (!policy.files.allow_external_drives || !policy.hardware.allow_usb_storage) && is_external {
        "Access Restricted\n\nExternal and removable drives are disabled for this account by your administrator."
            .to_owned()
    } else {
        format!("Access Restricted\n\nOpening '{}' is blocked for this account by your administrator.", path.display())
    }
}

#[cfg(test)]
mod tests {
    use neodesk_core::restrictions::{FileRestrictions, HardwareRestrictions};

    use super::*;

    fn fake_drive(label: &str, mount: &str, kind: DriveKind) -> DriveInfo {
        DriveInfo {
            id: None,
            letter: None,
            label: label.to_owned(),
            root: Some(format!("file://{mount}")),
            mount_point: Some(PathBuf::from(mount)),
            kind,
            can_eject: kind == DriveKind::Removable,
            icon_names: Vec::new(),
            device: None,
            fstype: None,
            block_size_bytes: None,
        }
    }

    #[test]
    fn external_drives_and_blocked_paths_are_enforced_including_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blocked = dir.path().join("private");
        let shared = blocked.join("Public");
        let link = dir.path().join("sneaky-link");
        std::fs::create_dir_all(&shared).expect("dirs");
        std::os::unix::fs::symlink(&blocked, &link).expect("symlink");

        let policy = AccountRestrictions {
            enabled: true,
            hardware: HardwareRestrictions { allow_usb_storage: true, ..Default::default() },
            files: FileRestrictions {
                allow_external_drives: false,
                read_only_files: false,
                blocked_paths: vec![blocked.display().to_string()],
                allowed_paths: vec![shared.display().to_string()],
            },
            ..Default::default()
        }
        .sanitized();

        let drives = vec![
            fake_drive("Local Disk", "/", DriveKind::Fixed),
            fake_drive("USB Stick", "/run/media/guest/USB", DriveKind::Removable),
            fake_drive("Phone", "/run/user/1001/gvfs/mtp", DriveKind::Device),
            fake_drive("External SSD", "/mnt/backup", DriveKind::Fixed),
        ];
        let kept = filter_drives_for_restrictions(drives, &policy);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].mount_point.as_deref(), Some(Path::new("/")));

        assert!(!is_path_permitted(&policy, &blocked));
        assert!(!is_path_permitted(&policy, &link), "symlink to blocked folder must be denied");
        assert!(is_path_permitted(&policy, &shared), "explicit allowed shared subfolder remains permitted");
        assert!(restriction_denied_message(Path::new("/run/media/guest/USB"), &policy).contains("External"));
        assert!(restriction_denied_message(&blocked, &policy).contains("Access Restricted"));
    }
}
