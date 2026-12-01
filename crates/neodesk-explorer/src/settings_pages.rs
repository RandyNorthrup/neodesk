// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/GeneralPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/AppearancePage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/LayoutPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/FoldersPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Settings/AdvancedPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/GeneralViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/AppearanceViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/LayoutViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Settings/FoldersViewModel.cs (MIT)

//! Settings' pages (SET-GEN, SET-APP, SET-LAY, SET-FLD, SET-ADV), in Files' order, of the cards Files' pages are
//! made of (the Community Toolkit's `SettingsCard` and `SettingsExpander`, `style/settings.css`). A page is data
//! ([`pages`]): the same data draws it and is searched (`settings.rs`). Each control reads and changes one key of
//! `[explorer]` through `Services`, and follows it when it is changed elsewhere.
//!
//! Only what File Explorer does is offered: a Files setting whose feature is not built (languages, dual pane, tags,
//! the context menu's entries, background pictures, folder aliases …) has no card here, rather than one that does
//! nothing. The header icons are Files' own `ThemedIcon`s of those settings (`App.ThemedIcons.Settings.*`), where
//! the pages at 802ee68 draw Segoe glyphs, which may not be shipped.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::config::{ExplorerConfig, Value};
use neodesk_explorer_core::dates::{DateFormat, Moment};

use crate::icons;
use crate::services::Services;
use crate::strings as s;

/// Files' `SettingsPageKind` of the pages File Explorer has (Actions, Tags and Developer tools hold only settings of
/// features not built yet; About is dropped by the owner).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// General.
    General,
    /// Appearance.
    Appearance,
    /// Layout.
    Layout,
    /// Files & folders.
    FilesAndFolders,
    /// Advanced.
    Advanced,
}

/// A card's control.
#[derive(Clone, Copy)]
pub enum Control {
    /// A `ToggleSwitch` of a true-or-false key.
    Toggle(&'static str),
    /// A `ComboBox` of a key's values and their names.
    Choice(&'static str, &'static [(&'static str, &'static str)]),
    /// A switch that shows a state File Explorer does not set itself.
    State(fn() -> bool),
    /// Nothing.
    Nothing,
}

/// What a card says under its header.
#[derive(Clone, Copy)]
pub enum Description {
    /// Nothing.
    Nothing,
    /// These words.
    Text(&'static str),
    /// The date format's samples (`DateFormatSample`).
    DateSamples,
}

/// One `SettingsCard`.
#[derive(Clone, Copy)]
pub struct Card {
    /// Its `ThemedIcon` (none for an expander's item).
    pub icon: Option<&'static str>,
    /// Its header.
    pub header: &'static str,
    /// What it says under it.
    pub description: Description,
    /// Its control.
    pub control: Control,
    /// When it can be used (Files' `IsEnabled` bindings).
    pub enabled: Option<fn(&ExplorerConfig) -> bool>,
}

/// What a page is made of.
#[derive(Clone)]
pub enum Part {
    /// A section's title.
    Section(&'static str),
    /// A card.
    Card(Card),
    /// A `SettingsExpander`: its header card, the startup pages above its items (when shown), and its items.
    Expander(Card, Option<fn(&ExplorerConfig) -> bool>, Vec<Card>),
}

/// A page: its kind, title, `ThemedIcon` and parts.
#[derive(Clone)]
pub struct Page {
    /// Which.
    pub kind: Kind,
    /// Its title (its name in the sidebar).
    pub title: &'static str,
    /// Its `ThemedIcon` (`SettingsPageViewModel`'s).
    pub icon: &'static str,
    /// What is on it.
    pub parts: Vec<Part>,
}

const fn card(icon: &'static str, header: &'static str, control: Control) -> Card {
    Card { icon: Some(icon), header, description: Description::Nothing, control, enabled: None }
}

const fn item(header: &'static str, control: Control) -> Card {
    Card { icon: None, header, description: Description::Nothing, control, enabled: None }
}

const DATE_FORMATS: &[(&str, &str)] =
    &[("application", s::DATE_APPLICATION), ("system", s::DATE_SYSTEM), ("universal", s::DATE_UNIVERSAL)];
const STARTUPS: &[(&str, &str)] =
    &[("new-tab", s::STARTUP_NEW_TAB), ("continue", s::STARTUP_CONTINUE), ("pages", s::STARTUP_PAGES)];
const THEMES: &[(&str, &str)] =
    &[("default", s::USE_SYSTEM_SETTING), ("light", s::LIGHT_THEME), ("dark", s::DARK_THEME)];
/// `AppearanceViewModel`'s order: None, Acrylic, Thin Acrylic, Mica, Mica Alt.
const BACKDROPS: &[(&str, &str)] = &[
    ("solid", s::BACKDROP_NONE),
    ("acrylic", s::ACRYLIC),
    ("thin-acrylic", s::THIN_ACRYLIC),
    ("mica", s::MICA),
    ("mica-alt", s::MICA_ALT),
];
const ITEM_COUNTS: &[(&str, &str)] = &[("total", s::TOTAL_COUNT), ("files_and_folders", s::SEPARATE_COUNTS)];
/// `AppearanceViewModel`'s `StatusCenterVisibilityOptions`.
const STATUS_CENTER_VISIBILITIES: &[(&str, &str)] =
    &[("always", s::ALWAYS), ("during-operations", s::DURING_FILE_OPERATIONS)];
/// The layouts File Explorer has of Files' `FolderLayoutModes` (List, Cards, Columns and Adaptive are not built).
const LAYOUTS: &[(&str, &str)] = &[("details", s::DETAILS), ("grid", s::GRID)];
const SORTS: &[(&str, &str)] = &[
    ("name", s::NAME),
    ("date-modified", s::DATE_MODIFIED),
    ("date-created", s::DATE_CREATED),
    ("size", s::SIZE),
    ("type", s::TYPE),
];
const SORT_PRIORITIES: &[(&str, &str)] = &[
    ("folders-first", s::SORT_FOLDERS_FIRST_LONG),
    ("files-first", s::SORT_FILES_FIRST_LONG),
    ("together", s::SORT_TOGETHER_LONG),
];
const SINGLE_CLICKS: &[(&str, &str)] =
    &[("never", s::NEVER), ("touch", s::ONLY_FOR_TOUCH), ("mouse", s::ONLY_FOR_MOUSE), ("always", s::ALWAYS)];
const DELETE_CONFIRMATIONS: &[(&str, &str)] =
    &[("always", s::ALWAYS), ("permanent-only", s::PERMANENT_DELETION_ONLY), ("never", s::NEVER)];
const SIZE_FORMATS: &[(&str, &str)] = &[("binary", s::BINARY), ("decimal", s::DECIMAL)];

/// The desktop entry File Explorer is the default for folders with (`neodesk migrate --explorer`).
const ENTRY: &str = "org.neodesk.FileExplorer.desktop";
const FOLDER_TYPE: &str = "inode/directory";

/// Whether File Explorer opens folders (SET-ADV-03: the state; the migration sets it).
fn is_default_file_manager() -> bool {
    gio::AppInfo::default_for_type(FOLDER_TYPE, false).and_then(|app| app.id()).is_some_and(|id| id == ENTRY)
}

/// Files' pages, as File Explorer has them.
#[must_use]
#[allow(clippy::too_many_lines)] // Files' five pages, card by card, as data
pub fn pages() -> Vec<Page> {
    let date = Card {
        description: Description::DateSamples,
        ..card("Settings.General.TimeDate", s::DATE_FORMAT, Control::Choice("date_format", DATE_FORMATS))
    };
    let startup = card("Settings.General.Startup", s::STARTUP_SETTINGS, Control::Choice("startup", STARTUPS));
    let widgets = card("Settings.General.Widgets", s::WIDGETS, Control::Nothing);
    let general = Page {
        kind: Kind::General,
        title: s::GENERAL,
        icon: "Settings.General",
        parts: vec![
            Part::Card(date),
            Part::Expander(
                startup,
                Some(|o| o.startup == "pages"),
                vec![item(s::OPEN_TAB_IN_EXISTING, Control::Toggle("open_tab_in_existing_window"))],
            ),
            Part::Expander(
                widgets,
                None,
                vec![
                    item(s::QUICK_ACCESS, Control::Toggle("show_quick_access_widget")),
                    item(s::DRIVES, Control::Toggle("show_drives_widget")),
                    item(s::FAVORITES, Control::Toggle("show_favorites_widget")),
                ],
            ),
        ],
    };
    let count = Card {
        enabled: Some(|o| o.show_status_bar),
        ..item(s::ITEM_COUNT_FORMAT, Control::Choice("status_bar_item_count", ITEM_COUNTS))
    };
    let appearance = Page {
        kind: Kind::Appearance,
        title: s::APPEARANCE,
        icon: "Settings.Appearance",
        parts: vec![
            Part::Card(card("Settings.General.Theme", s::THEME, Control::Choice("theme", THEMES))),
            Part::Card(card("Settings.General.BackdropMaterial", s::BACKDROP, Control::Choice("backdrop", BACKDROPS))),
            // "Address bar" (its PathIcon WebAsset): the shelf pane's button is Files' development builds' only
            Part::Expander(
                card("PathIcon.WebAsset", s::ADDRESS_BAR, Control::Nothing),
                None,
                vec![item(
                    s::SHOW_STATUS_CENTER_BUTTON,
                    Control::Choice("status_center_visibility", STATUS_CENTER_VISIBILITIES),
                )],
            ),
            Part::Expander(
                card("Settings.General.StatusBar", s::SHOW_STATUS_BAR, Control::Toggle("show_status_bar")),
                None,
                vec![count],
            ),
        ],
    };
    let layout = Page {
        kind: Kind::Layout,
        title: s::LAYOUT,
        icon: "Settings.Layout",
        parts: vec![
            // LayoutPage.xaml's "Folder Overrides" (SET-LAY-01; its FontIcon E621 is a Segoe glyph: Files' own
            // LayoutSync picture stands for it)
            Part::Card(card(
                "Settings.General.LayoutSync",
                s::SYNC_FOLDER_PREFERENCES,
                Control::Toggle("sync_folder_preferences"),
            )),
            Part::Card(card("Settings.General.SetLayout", s::LAYOUT_TYPE, Control::Choice("default_layout", LAYOUTS))),
            Part::Section(s::SORTING_AND_GROUPING),
            Part::Expander(
                card("Sorting", s::SORT_BY, Control::Choice("default_sort", SORTS)),
                None,
                vec![
                    item(s::SORT_IN_DESCENDING_ORDER, Control::Toggle("default_sort_descending")),
                    item(s::SORT_PRIORITY, Control::Choice("default_sort_priority", SORT_PRIORITIES)),
                ],
            ),
            Part::Section(s::DETAILS_VIEW),
            Part::Card(card("Settings.Layout", s::AUTO_SIZE_COLUMNS, Control::Toggle("details_auto_size_columns"))),
            Part::Expander(
                card("Settings.General.EditColumns", s::COLUMNS, Control::Nothing),
                None,
                vec![
                    item(s::SIZE_COLUMN, Control::Toggle("show_size_column")),
                    item(s::TYPE_COLUMN, Control::Toggle("show_type_column")),
                    item(s::DATE_COLUMN, Control::Toggle("show_date_column")),
                ],
            ),
        ],
    };
    let folders = Page {
        kind: Kind::FilesAndFolders,
        title: s::FILES_AND_FOLDERS_PAGE,
        icon: "Settings.FilesFolders",
        parts: vec![
            Part::Section(s::DISPLAY),
            Part::Expander(
                card("Status.Hidden", s::HIDDEN_ITEMS, Control::Nothing),
                None,
                vec![
                    item(s::SHOW_HIDDEN_ITEMS, Control::Toggle("show_hidden_items")),
                    item(s::SHOW_DOT_FILES, Control::Toggle("show_dot_files")),
                ],
            ),
            Part::Card(card(
                "Settings.General.FileExt",
                s::SHOW_FILE_EXTENSIONS,
                Control::Toggle("show_file_extensions"),
            )),
            Part::Card(card("Settings.General.Thumbnails", s::SHOW_THUMBNAILS, Control::Toggle("show_thumbnails"))),
            Part::Section(s::BEHAVIORS),
            Part::Expander(
                card("Settings.General.Click", s::SINGLE_CLICK_TO_OPEN, Control::Nothing),
                None,
                vec![
                    item(s::OPEN_FILES_WITH_ONE_CLICK, Control::Choice("open_files_with_single_click", SINGLE_CLICKS)),
                    item(
                        s::OPEN_FOLDERS_WITH_ONE_CLICK,
                        Control::Choice("open_folders_with_single_click", SINGLE_CLICKS),
                    ),
                ],
            ),
            Part::Card(card(
                "Settings.General.DeleteConfirm",
                s::DELETE_CONFIRMATION,
                Control::Choice("delete_confirmation", DELETE_CONFIRMATIONS),
            )),
            Part::Card(card(
                "Settings.General.FileExtWarning",
                s::EXTENSION_WARNING,
                Control::Toggle("show_file_extension_warning"),
            )),
            Part::Card(card(
                "Settings.General.FolderSize",
                s::SIZE_FORMAT,
                Control::Choice("size_format", SIZE_FORMATS),
            )),
        ],
    };
    let manager = Card {
        description: Description::Text(s::DEFAULT_FILE_MANAGER_STATE),
        ..card("Settings.General.FilesDefault", s::DEFAULT_FILE_MANAGER, Control::State(is_default_file_manager))
    };
    let advanced = Page {
        kind: Kind::Advanced,
        title: s::ADVANCED,
        icon: "Settings.Advanced",
        parts: vec![Part::Section(s::EXPERIMENTAL), Part::Card(manager)],
    };
    vec![general, appearance, layout, folders, advanced]
}

/// A page drawn: its widget, what keeps it true, and where each card is (for the search's jumps).
pub struct Drawn {
    /// The page.
    pub widget: gtk::Box,
    /// Show the settings as they are now.
    pub refresh: Rc<dyn Fn()>,
    /// Each card's header, its expander's header if it is an expander's item, and its widget.
    pub cards: Vec<(Option<&'static str>, &'static str, gtk::Widget)>,
    /// Each expander: its header and a way to open it.
    pub expanders: Vec<(&'static str, Opener)>,
}

/// Opens (true) or closes an expander.
pub type Opener = Rc<dyn Fn(bool)>;

type Refreshers = Rc<std::cell::RefCell<Vec<Box<dyn Fn(&ExplorerConfig)>>>>;

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label
}

fn option(services: &Services, key: &str) -> Option<Value> {
    services.config.borrow().get("explorer", key)
}

/// "ex: 5 seconds ago, Thursday, December 31, 2021" (`GeneralViewModel.DateFormatSample`: now less 5 seconds, and the
/// last day of the year five years before at 14:30).
#[must_use]
pub fn date_samples(format: DateFormat, now: Moment) -> String {
    let first = Moment { unix_micros: now.unix_micros - SAMPLE_AGO_US, ..now };
    let year = glib::DateTime::from_unix_local(now.unix_micros / MICROS)
        .map_or(SAMPLE_FALLBACK_YEAR, |d| d.year() - SAMPLE_YEARS_BACK);
    let second = glib::DateTime::from_local(year, DECEMBER, LAST_DAY, SAMPLE_HOUR, SAMPLE_MINUTE, 0.0)
        .map_or(first, |d| Moment::local(d.to_unix() * MICROS));
    s::with_texts(s::DATE_FORMAT_SAMPLE, &[&format.short_label(now, first), &format.short_label(now, second)])
}

const MICROS: i64 = 1_000_000;
const SAMPLE_AGO_US: i64 = 5 * MICROS;
const SAMPLE_YEARS_BACK: i32 = 5;
const SAMPLE_FALLBACK_YEAR: i32 = 2021;
const DECEMBER: i32 = 12;
const LAST_DAY: i32 = 31;
const SAMPLE_HOUR: i32 = 14;
const SAMPLE_MINUTE: i32 = 30;

/// The control of `control`, following its key.
fn control_of(services: &Rc<Services>, control: Control, header: &str, refreshers: &Refreshers) -> Option<gtk::Widget> {
    match control {
        Control::Nothing => None,
        Control::Toggle(key) => {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.add_css_class("explorer-settings-toggle");
            row.set_valign(gtk::Align::Center);
            let state = gtk::Label::new(None);
            let switch = gtk::Switch::new();
            switch.set_valign(gtk::Align::Center);
            switch.update_property(&[gtk::accessible::Property::Label(header)]);
            row.append(&state);
            row.append(&switch);
            let on = |services: &Services| matches!(option(services, key), Some(Value::Bool(true)));
            let shown = {
                let (switch, state) = (switch.clone(), state.clone());
                move |active: bool| {
                    switch.set_active(active);
                    state.set_text(if active { s::TOGGLE_ON } else { s::TOGGLE_OFF });
                }
            };
            shown(on(services));
            let weak = Rc::downgrade(services);
            let said = state.clone();
            switch.connect_active_notify(move |switch| {
                let active = switch.is_active();
                said.set_text(if active { s::TOGGLE_ON } else { s::TOGGLE_OFF });
                if let Some(services) = weak.upgrade()
                    && on(&services) != active
                {
                    services.set_option(key, &Value::Bool(active));
                }
            });
            let weak = Rc::downgrade(services);
            refreshers.borrow_mut().push(Box::new(move |_| {
                if let Some(services) = weak.upgrade() {
                    shown(on(&services));
                }
            }));
            Some(row.upcast())
        }
        Control::Choice(key, choices) => {
            let names: Vec<&str> = choices.iter().map(|(_, name)| *name).collect();
            let choice = gtk::DropDown::from_strings(&names);
            choice.set_valign(gtk::Align::Center);
            choice.update_property(&[gtk::accessible::Property::Label(header)]);
            let index = move |services: &Services| {
                let value = option(services, key);
                choices.iter().position(|(v, _)| matches!(&value, Some(Value::Str(found)) if found == v))
            };
            let at = |position: Option<usize>| position.and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
            choice.set_selected(at(index(services)));
            let weak = Rc::downgrade(services);
            choice.connect_selected_notify(move |choice| {
                let Some(services) = weak.upgrade() else { return };
                let picked = usize::try_from(choice.selected()).ok().and_then(|i| choices.get(i));
                if let Some((value, _)) = picked
                    && index(&services) != usize::try_from(choice.selected()).ok()
                {
                    services.set_option(key, &Value::Str((*value).to_owned()));
                }
            });
            let weak = Rc::downgrade(services);
            let shown = choice.clone();
            refreshers.borrow_mut().push(Box::new(move |_| {
                if let Some(services) = weak.upgrade() {
                    let wanted = at(index(&services));
                    if shown.selected() != wanted {
                        shown.set_selected(wanted);
                    }
                }
            }));
            Some(choice.upcast())
        }
        Control::State(state) => {
            let switch = gtk::Switch::builder().active(state()).sensitive(false).valign(gtk::Align::Center).build();
            switch.update_property(&[gtk::accessible::Property::Label(header)]);
            let words = gtk::Label::new(Some(if state() { s::TOGGLE_ON } else { s::TOGGLE_OFF }));
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.add_css_class("explorer-settings-toggle");
            row.set_valign(gtk::Align::Center);
            row.append(&words);
            row.append(&switch);
            refreshers.borrow_mut().push(Box::new(move |_| {
                switch.set_active(state());
                words.set_text(if state() { s::TOGGLE_ON } else { s::TOGGLE_OFF });
            }));
            Some(row.upcast())
        }
    }
}

/// A card's row: its icon, header and description, and its control at the end (`SettingsCard`'s template).
fn card_row(services: &Rc<Services>, card: &Card, class: &str, refreshers: &Refreshers) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class(class);
    row.set_layout_manager(Some(crate::card_layout::CardLayout::new())); // SettingsCard's wrapping by width
    if let Some(icon) = card.icon {
        let image = gtk::Image::from_icon_name(&icons::name(icon));
        image.add_css_class(crate::card_layout::ICON);
        image.set_valign(gtk::Align::Center);
        row.append(&image);
    }
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.add_css_class(crate::card_layout::TEXT);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&label(card.header, "explorer-settings-card-header"));
    match card.description {
        Description::Nothing => {}
        Description::Text(words) => text.append(&label(words, "explorer-settings-card-description")),
        Description::DateSamples => {
            let samples = label("", "explorer-settings-card-description");
            let weak = Rc::downgrade(services);
            let shown = samples.clone();
            let show = move || {
                if let Some(services) = weak.upgrade() {
                    let format = crate::display::Shown::of(&services.options()).dates;
                    shown.set_text(&date_samples(format, Moment::now()));
                }
            };
            show();
            refreshers.borrow_mut().push(Box::new(move |_| show()));
            text.append(&samples);
        }
    }
    row.append(&text);
    if let Some(control) = control_of(services, card.control, card.header, refreshers) {
        if let Some(enabled) = card.enabled {
            let target = control.clone();
            let header = text.clone();
            refreshers.borrow_mut().push(Box::new(move |options| {
                target.set_sensitive(enabled(options));
                header.set_sensitive(enabled(options));
            }));
        }
        row.append(&control);
    }
    row.update_property(&[gtk::accessible::Property::Label(card.header)]);
    row
}

/// The startup pages (`GeneralPage.xaml`'s ItemsHeader): "Add page" (Home, or a folder to browse to) and the pages,
/// each with Remove.
fn startup_pages(services: &Rc<Services>, refreshers: &Refreshers) -> gtk::Box {
    let header = gtk::Box::new(gtk::Orientation::Vertical, 0);
    header.add_css_class("explorer-settings-items-header");
    let add_menu = gio::Menu::new();
    add_menu.append(Some(s::HOME), Some("win.settings-add-page::Home"));
    add_menu.append(Some(s::BROWSE), Some("win.settings-browse-page"));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.add_css_class("explorer-appbar-content");
    content.append(&gtk::Image::from_icon_name(&icons::name("New.Item")));
    content.append(&gtk::Label::new(Some(s::ADD_PAGE)));
    let add = gtk::MenuButton::builder()
        .child(&content)
        .popover(&crate::menu::popover(&add_menu, crate::window::menu_keys, crate::menu::Opening::Unrolled))
        .halign(gtk::Align::Start)
        .build();
    add.update_property(&[gtk::accessible::Property::Label(s::ADD_PAGE)]);
    header.append(&add);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    header.append(&list);
    let weak = Rc::downgrade(services);
    let shown_in = list.clone();
    let show = move |options: &ExplorerConfig| {
        while let Some(child) = shown_in.first_child() {
            shown_in.remove(&child);
        }
        for (index, page) in options.startup_pages.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.add_css_class("explorer-settings-startup-page");
            let name = gtk::Label::new(Some(page));
            name.set_hexpand(true);
            name.set_xalign(0.0);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            name.set_tooltip_text(Some(page));
            let remove = crate::chrome::icon_button("Delete", s::REMOVE, None);
            let weak = weak.clone();
            remove.connect_clicked(move |_| {
                if let Some(services) = weak.upgrade() {
                    let mut pages = services.options().startup_pages.clone();
                    if index < pages.len() {
                        pages.remove(index);
                        services.set_option("startup_pages", &Value::List(pages));
                    }
                }
            });
            row.append(&name);
            row.append(&remove);
            shown_in.append(&row);
        }
    };
    show(&services.options());
    refreshers.borrow_mut().push(Box::new(show));
    header
}

/// An expander (`SettingsExpander`): its header card with the chevron, opened by a click, and its items below.
fn expander(
    services: &Rc<Services>,
    header_card: &Card,
    pages_when: Option<fn(&ExplorerConfig) -> bool>,
    items: &[Card],
    drawn: &mut Drawn,
    refreshers: &Refreshers,
) -> gtk::Box {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.add_css_class("explorer-settings-expander");
    let header = card_row(services, header_card, "explorer-settings-card", refreshers);
    header.add_css_class("explorer-settings-expander-header");
    let chevron = gtk::Button::from_icon_name(&icons::name("glyph.chevrondown"));
    chevron.add_css_class(crate::card_layout::CHEVRON);
    chevron.set_valign(gtk::Align::Center);
    chevron.set_tooltip_text(Some(SHOW_ALL));
    chevron.update_property(&[gtk::accessible::Property::Label(header_card.header)]);
    chevron.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
    header.append(&chevron);
    outer.append(&header);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-settings-items");
    if let Some(when) = pages_when {
        let pages = startup_pages(services, refreshers);
        let shown = pages.clone();
        refreshers.borrow_mut().push(Box::new(move |options| shown.set_visible(when(options))));
        body.append(&pages);
    }
    for card in items {
        let row = card_row(services, card, "explorer-settings-item", refreshers);
        drawn.cards.push((Some(header_card.header), card.header, row.clone().upcast()));
        body.append(&row);
    }
    // WinUI's Expander: down in 333 ms (KeySpline 0,0,0,1), up in 167 ms (1,1,0,1); GTK's slide eases its own way
    let revealer = gtk::Revealer::builder()
        .child(&body)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(EXPAND_MS)
        .reveal_child(false)
        .build();
    outer.append(&revealer);
    let open = Rc::new(Cell::new(false));
    let set: Rc<dyn Fn(bool)> = {
        let (outer, revealer, chevron, open) = (outer.clone(), revealer.clone(), chevron.clone(), Rc::clone(&open));
        Rc::new(move |opened: bool| {
            open.set(opened);
            revealer.set_transition_duration(if opened { EXPAND_MS } else { COLLAPSE_MS });
            revealer.set_reveal_child(opened);
            chevron.update_state(&[gtk::accessible::State::Expanded(Some(opened))]);
            if opened {
                outer.add_css_class("expanded");
            } else {
                outer.remove_css_class("expanded");
            }
        })
    };
    let toggle = Rc::clone(&set);
    let state = Rc::clone(&open);
    chevron.connect_clicked(move |_| toggle(!state.get()));
    let click = gtk::GestureClick::new();
    let (toggle, state) = (Rc::clone(&set), Rc::clone(&open));
    let target = chevron.downgrade();
    click.connect_released(move |gesture, _, x, y| {
        // a click on the header (not on its control) opens or closes it
        let picked = gesture.widget().and_then(|w| w.pick(x, y, gtk::PickFlags::DEFAULT));
        let on_control = picked.is_some_and(|w| {
            w.ancestor(gtk::Switch::static_type()).is_some()
                || w.ancestor(gtk::DropDown::static_type()).is_some()
                || target.upgrade().is_some_and(|c| w == *c.upcast_ref::<gtk::Widget>() || w.is_ancestor(&c))
        });
        if !on_control {
            toggle(!state.get());
        }
    });
    header.add_controller(click);
    drawn.expanders.push((header_card.header, set));
    drawn.cards.push((None, header_card.header, outer.clone().upcast()));
    outer
}

/// `SettingsExpanderChevronToolTip`.
const SHOW_ALL: &str = "Show all settings";
const EXPAND_MS: u32 = 333;
const COLLAPSE_MS: u32 = 167;

/// Draw `page`.
#[must_use]
pub fn draw(page: &Page, services: &Rc<Services>) -> Drawn {
    let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
    widget.add_css_class("explorer-settings-page");
    let refreshers: Refreshers = Rc::default();
    let mut drawn = Drawn { widget: widget.clone(), refresh: Rc::new(|| {}), cards: Vec::new(), expanders: Vec::new() };
    widget.append(&label(page.title, "explorer-settings-title"));
    for part in &page.parts {
        match part {
            Part::Section(title) => widget.append(&label(title, "explorer-settings-section")),
            Part::Card(card) => {
                let row = card_row(services, card, "explorer-settings-card", &refreshers);
                drawn.cards.push((None, card.header, row.clone().upcast()));
                widget.append(&row);
            }
            Part::Expander(card, pages, items) => {
                let shown = expander(services, card, *pages, items, &mut drawn, &refreshers);
                widget.append(&shown);
            }
        }
    }
    let weak = Rc::downgrade(services);
    let refresh: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(services) = weak.upgrade() {
            let options = services.options().clone();
            for refresh in refreshers.borrow().iter() {
                refresh(&options);
            }
        }
    });
    refresh();
    drawn.refresh = refresh;
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_names_a_key_of_the_config() {
        let defaults = neodesk_core::config::Config::default();
        let mut keys = Vec::new();
        for page in pages() {
            for part in page.parts {
                let cards: Vec<Card> = match part {
                    Part::Section(_) => Vec::new(),
                    Part::Card(card) => vec![card],
                    Part::Expander(card, _, items) => std::iter::once(card).chain(items).collect(),
                };
                for card in cards {
                    match card.control {
                        Control::Toggle(key) => {
                            assert!(matches!(defaults.get("explorer", key), Some(Value::Bool(_))), "{key}");
                            keys.push(key);
                        }
                        Control::Choice(key, choices) => {
                            for (value, _) in choices {
                                let set = defaults.with_value("explorer", key, &Value::Str((*value).to_owned()));
                                assert!(set.is_ok(), "{key} = {value}: {set:?}");
                            }
                            keys.push(key);
                        }
                        Control::State(_) | Control::Nothing => {}
                    }
                }
            }
        }
        keys.sort_unstable();
        let count = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), count, "a key on two cards");
    }

    #[test]
    fn the_date_samples_are_files() {
        let now = Moment { unix_micros: 1_795_392_000 * MICROS, utc_offset_seconds: 0 };
        let said = date_samples(DateFormat::Universal, now);
        assert!(said.starts_with("ex: 2026-11-2"), "{said}");
        assert!(said.ends_with("2021-12-31 14:30:00"), "{said}");
        assert!(date_samples(DateFormat::Application, now).starts_with("ex: 5 seconds ago, "));
    }
}
