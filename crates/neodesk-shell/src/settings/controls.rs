// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The building blocks of every Settings page: declarative controls bound to a backend (`neodesk.settings.controls`).
//!
//! A control says what it shows and how it reads and writes its value; the page renders it (switch, menu, slider,
//! text field, list, button or read-only value), labels it for assistive technology, and re-reads the value when
//! the page is shown so a change made elsewhere is visible. A setter that cannot apply the value returns a
//! [`SettingError`]; the page shows the message and puts the control back to the real current value.
//!
//! Controls live on Settings' own thread (see [`super::service`]), with the backends they read: their functions are
//! plain `Rc` closures, as the Python page's were plain callables. The window on GTK's thread sees only what they
//! read ([`super::view`]).

use std::fmt;
use std::rc::Rc;

/// The value was not applied (or could not be read); the message is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingError(pub String);

impl SettingError {
    /// An error with `message`.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for SettingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SettingError {}

/// What a control's functions return.
pub type Res<T> = Result<T, SettingError>;

/// A function reading a value.
pub type Get<T> = Rc<dyn Fn() -> Res<T>>;
/// A function applying a value.
pub type Set<T> = Rc<dyn Fn(T) -> Res<()>>;
/// (value, label) pairs of a menu.
pub type Options = Vec<(String, String)>;

/// A reader of `T` from a closure.
pub fn get<T>(f: impl Fn() -> Res<T> + 'static) -> Get<T> {
    Rc::new(f)
}

/// A writer of `T` from a closure.
pub fn set<T>(f: impl Fn(T) -> Res<()> + 'static) -> Set<T> {
    Rc::new(f)
}

/// A reader that cannot fail.
pub fn always<T>(f: impl Fn() -> T + 'static) -> Get<T> {
    Rc::new(move || Ok(f()))
}

/// Fixed menu options from (value, label) pairs.
#[must_use]
pub fn options(pairs: &[(&str, &str)]) -> Options {
    pairs.iter().map(|(v, l)| ((*v).to_owned(), (*l).to_owned())).collect()
}

/// An on/off switch.
#[derive(Clone)]
pub struct Toggle {
    /// Its label.
    pub label: String,
    /// Optional stable backend identity for dynamic groups (`#362`).
    pub key: Option<String>,
    /// The current state.
    pub get: Get<bool>,
    /// Applies a new state.
    pub set: Set<bool>,
    /// The line under the label ("" for none).
    pub description: String,
}

/// One of a fixed list of options: (value, label) pairs.
#[derive(Clone)]
pub struct Choice {
    /// Its label.
    pub label: String,
    /// Optional stable backend identity for dynamic groups (`#362`).
    pub key: Option<String>,
    /// The options, read on every refresh.
    pub options: Get<Options>,
    /// The current value.
    pub get: Get<String>,
    /// Applies a chosen value.
    pub set: Set<String>,
    /// The line under the label.
    pub description: String,
}

/// A number in a range.
#[derive(Clone)]
pub struct Slider {
    /// Its label.
    pub label: String,
    /// Optional stable backend identity for dynamic groups (`#362`).
    pub key: Option<String>,
    /// The lowest value.
    pub minimum: f64,
    /// The highest value.
    pub maximum: f64,
    /// The step.
    pub step: f64,
    /// The current value.
    pub get: Get<f64>,
    /// Applies a new value.
    pub set: Set<f64>,
    /// Written after the number (" %", "x").
    pub unit: String,
    /// The line under the label.
    pub description: String,
    /// Whether its row shows, read on every refresh before its value (None: always); hidden, it is not read.
    pub shown: Option<Get<bool>>,
}

impl Slider {
    /// The slider, its row shown only while `shown` says so (`c.Slider(..., shown=)`).
    #[must_use]
    pub fn shown_when(self, shown: Get<bool>) -> Control {
        Control::Slider(Self { shown: Some(shown), ..self })
    }
}

/// A line of text; `set` validates it.
#[derive(Clone)]
pub struct Text {
    /// Its label.
    pub label: String,
    /// The current text.
    pub get: Get<String>,
    /// Applies typed text (on Enter, and also on focus leave when `commit_on_blur` is set).
    pub set: Set<String>,
    /// Shown while empty.
    pub placeholder: String,
    /// The line under the label.
    pub description: String,
    /// Mask typed characters (password/key entry with reveal toggle).
    pub secret: bool,
    /// Optional native file picker (`(dialog_title, glob_patterns)`) placed beside the entry.
    pub file_picker: Option<(String, Vec<String>)>,
    /// Commit edited text automatically when the field loses focus (ideal for multi-field forms).
    pub commit_on_blur: bool,
}

impl Text {
    /// Mask typed characters with a reveal-eye toggle.
    #[must_use]
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// Attach a native `Browse…` file dialog filtered to `patterns`.
    #[must_use]
    pub fn file_picker(mut self, title: &str, patterns: &[&str]) -> Self {
        self.file_picker = Some((title.to_owned(), patterns.iter().map(|p| (*p).to_owned()).collect()));
        self
    }

    /// Save the field's text automatically when focus leaves it (no Enter key required).
    #[must_use]
    pub fn commit_on_blur(mut self) -> Self {
        self.commit_on_blur = true;
        self
    }
}

/// An editable list of strings (folders, pinned apps …): add, remove, reorder.
#[derive(Clone)]
pub struct Items {
    /// Its label.
    pub label: String,
    /// The items.
    pub get: Get<Vec<String>>,
    /// Applies a changed list.
    pub set: Set<Vec<String>>,
    /// An item as people read it (None: the item itself).
    pub describe: Option<Describe>,
    /// The add button's label (the Python control's; no page asks for new items with a button of its own).
    pub add_label: String,
    /// Up and down buttons on each item.
    pub reorderable: bool,
    /// The line under the label.
    pub description: String,
}

/// An item of a list as people read it.
pub type Describe = Rc<dyn Fn(&str) -> Res<String>>;

/// What a row action does with the row's text field (its text, "" without one); Some message to show.
pub type RowRun = Rc<dyn Fn(String) -> Res<Option<String>>>;

/// A button on a row; with `text_hint` the row first shows a field and passes its text to `run`.
#[derive(Clone)]
pub struct RowAction {
    /// The button's label.
    pub label: String,
    /// What it does.
    pub run: RowRun,
    /// The field's placeholder (None: no field).
    pub text_hint: Option<String>,
    /// The field hides what is typed.
    pub secret: bool,
    /// Drawn as a dangerous action.
    pub destructive: bool,
}

impl RowAction {
    /// A plain button.
    pub fn new(label: &str, run: impl Fn() -> Res<String> + 'static) -> Self {
        Self {
            label: label.to_owned(),
            run: Rc::new(move |_text| run().map(Some)),
            text_hint: None,
            secret: false,
            destructive: false,
        }
    }

    /// A button that first shows a field (`hint`) and passes its text.
    pub fn with_text(label: &str, hint: &str, run: impl Fn(String) -> Res<String> + 'static) -> Self {
        Self {
            label: label.to_owned(),
            run: Rc::new(move |text| run(text).map(Some)),
            text_hint: Some(hint.to_owned()),
            secret: false,
            destructive: false,
        }
    }

    /// The field hides what is typed.
    #[must_use]
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// Drawn as a dangerous action.
    #[must_use]
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

/// One line of a dynamic list (a network, a device): what it is and what can be done with it.
#[derive(Clone)]
pub struct Row {
    /// Its title.
    pub title: String,
    /// The line under it ("" for none).
    pub detail: String,
    /// Its buttons.
    pub actions: Vec<RowAction>,
    /// A symbolic icon name, at text size ("" for none).
    pub icon: String,
    /// An app's own icon (a GIO icon string: a name or an image file), at app size ("" for none).
    pub app_icon: String,
}

impl Row {
    /// A row with a symbolic icon.
    #[must_use]
    pub fn new(title: &str, detail: &str, actions: Vec<RowAction>, icon: &str) -> Self {
        Self {
            title: title.to_owned(),
            detail: detail.to_owned(),
            actions,
            icon: icon.to_owned(),
            app_icon: String::new(),
        }
    }
}

/// A list that changes on its own (networks in range, nearby devices); re-read on every refresh.
#[derive(Clone)]
pub struct Rows {
    /// Its label.
    pub label: String,
    /// The rows.
    pub rows: Get<Vec<Row>>,
    /// Shown when there are none.
    pub empty: String,
    /// The line under the label.
    pub description: String,
}

/// A button that does something now; Some message to show.
#[derive(Clone)]
pub struct Action {
    /// Its label (also the button's).
    pub label: String,
    /// What it does.
    pub run: Get<Option<String>>,
    /// The line under the label.
    pub description: String,
    /// Drawn as a dangerous action.
    pub destructive: bool,
}

/// A read-only value.
#[derive(Clone)]
pub struct Info {
    /// Its label.
    pub label: String,
    /// The value.
    pub get: Get<String>,
}

/// A live level (0 to 1), read only while the page is on screen; `start`/`stop` run on show and hide.
#[derive(Clone)]
pub struct Meter {
    /// Its label.
    pub label: String,
    /// Where the level is kept (written by whatever measures it, read by the page ten times a second).
    pub level: Level,
    /// Starts measuring.
    pub start: Rc<dyn Fn()>,
    /// Stops measuring.
    pub stop: Rc<dyn Fn()>,
    /// The line under the label.
    pub description: String,
}

/// A level from 0 to 1 shared between whatever measures it and the page that shows it.
#[derive(Debug, Clone, Default)]
pub struct Level(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl Level {
    /// The level now.
    #[must_use]
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Set the level.
    pub fn set(&self, value: f64) {
        self.0.store(value.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
}

/// Controls that come and go with the system (one volume slider per playing app); re-read on every refresh.
#[derive(Clone)]
pub struct Group {
    /// Its label.
    pub label: String,
    /// The controls.
    pub controls: Get<Vec<Control>>,
    /// Shown when there are none.
    pub empty: String,
    /// The line under the label.
    pub description: String,
}

/// One screen in an Arrangement, in logical pixels plus rich display metadata for the macOS/Windows canvas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// Its output name (e.g. `"eDP-1"`).
    pub name: String,
    /// Human-friendly display description (e.g. `"APP Color LCD"`).
    pub description: String,
    /// Left edge in logical pixels.
    pub x: i64,
    /// Top edge in logical pixels.
    pub y: i64,
    /// Logical width.
    pub width: i64,
    /// Logical height.
    pub height: i64,
    /// Physical panel mode width (0 when unspecified).
    pub physical_width: i64,
    /// Physical panel mode height (0 when unspecified).
    pub physical_height: i64,
    /// Refresh rate in millihertz (e.g. `60000` for `60.00 Hz`).
    pub refresh_mhz: i64,
    /// Scale percentage (e.g. `200` for `2.0x`).
    pub scale_percent: i64,
    /// Primary (main) display.
    pub primary: bool,
    /// Currently selected display in Settings.
    pub selected: bool,
    /// Output being mirrored, if any.
    pub mirror_of: Option<String>,
}

impl Screen {
    /// Minimal logical-geometry screen (used in layout math & unit tests).
    #[must_use]
    pub fn simple(name: impl Into<String>, x: i64, y: i64, width: i64, height: i64) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            x,
            y,
            width,
            height,
            physical_width: width,
            physical_height: height,
            refresh_mhz: 60_000,
            scale_percent: 100,
            primary: false,
            selected: false,
            mirror_of: None,
        }
    }
}

/// Screens to drag into place; `move` gets the new top-left corner of the screen that was dropped,
/// and `select` (when set) runs when the user clicks a display on the canvas.
#[derive(Clone)]
pub struct Arrangement {
    /// Its label.
    pub label: String,
    /// The screens.
    pub screens: Get<Vec<Screen>>,
    /// Places a screen.
    pub r#move: Rc<dyn Fn(String, i64, i64) -> Res<()>>,
    /// Selects a screen on click (optional).
    pub select: Option<Set<String>>,
    /// The line under the label.
    pub description: String,
}

/// One card in a visual preview gallery (static wallpapers, live video/GIF/Wallpaper Engine/Lively packages).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GalleryItem {
    /// Value sent to the setter when clicked (path or `""` for automatic theme match).
    pub value: String,
    /// Card title.
    pub title: String,
    /// Format/status subtitle.
    pub subtitle: String,
    /// Static image/poster file path for the card thumbnail.
    pub preview_path: Option<String>,
    /// Whether this item is a live/animated wallpaper.
    pub is_live: bool,
    /// Whether this item is currently active.
    pub selected: bool,
}

/// Full visual state of a Wallpaper & Live Wallpaper gallery control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GalleryState {
    /// Active wallpaper title shown on the hero preview card.
    pub active_title: String,
    /// Active wallpaper metadata subtitle.
    pub active_subtitle: String,
    /// Static poster/image path for the hero preview.
    pub active_preview: Option<String>,
    /// Playable media path for live hero preview playback.
    pub active_media: Option<String>,
    /// Whether the active wallpaper is live/animated.
    pub active_is_live: bool,
    /// Solid backdrop colour (`#rrggbb`).
    pub active_colour: String,
    /// Whether solid-colour mode is active.
    pub is_colour_mode: bool,
    /// Active fit mode (`fill`, `fit`, `centre`, `stretch`).
    pub fit: String,
    /// Selectable preview cards.
    pub items: Vec<GalleryItem>,
}

/// A visual wallpaper / live-wallpaper preview gallery with hero live preview and file/folder pickers.
#[derive(Clone)]
pub struct Gallery {
    /// Its label.
    pub label: String,
    /// Current gallery items & active hero preview state.
    pub state: Get<GalleryState>,
    /// Applies a selected or browsed wallpaper value.
    pub set: Set<String>,
    /// The line under the label.
    pub description: String,
}

/// A search field: `set` gets the text while it is typed, and only narrows what its page shows.
#[derive(Clone)]
pub struct Search {
    /// Its label.
    pub label: String,
    /// The current text.
    pub get: Get<String>,
    /// Narrows the list to the typed text.
    pub set: Set<String>,
    /// Shown while empty.
    pub placeholder: String,
    /// It stays above the page while the list scrolls.
    pub pinned: bool,
}

/// Any control.
#[derive(Clone)]
pub enum Control {
    /// An on/off switch.
    Toggle(Toggle),
    /// A menu.
    Choice(Choice),
    /// A slider.
    Slider(Slider),
    /// A text field.
    Text(Text),
    /// A search field.
    Search(Search),
    /// An editable list.
    Items(Items),
    /// A live list.
    Rows(Rows),
    /// A button.
    Action(Action),
    /// A read-only value.
    Info(Info),
    /// A live level.
    Meter(Meter),
    /// Controls that come and go.
    Group(Group),
    /// Screens to drag.
    Arrangement(Arrangement),
    /// Visual preview gallery (wallpapers & live wallpapers).
    Gallery(Gallery),
}

impl Control {
    /// Its label.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Toggle(c) => &c.label,
            Self::Choice(c) => &c.label,
            Self::Slider(c) => &c.label,
            Self::Text(c) => &c.label,
            Self::Search(c) => &c.label,
            Self::Items(c) => &c.label,
            Self::Rows(c) => &c.label,
            Self::Action(c) => &c.label,
            Self::Info(c) => &c.label,
            Self::Meter(c) => &c.label,
            Self::Group(c) => &c.label,
            Self::Arrangement(c) => &c.label,
            Self::Gallery(c) => &c.label,
        }
    }

    /// The line under its label ("" for none; a read-only value and a search field have none).
    #[must_use]
    pub fn description(&self) -> &str {
        match self {
            Self::Toggle(c) => &c.description,
            Self::Choice(c) => &c.description,
            Self::Slider(c) => &c.description,
            Self::Text(c) => &c.description,
            Self::Items(c) => &c.description,
            Self::Rows(c) => &c.description,
            Self::Action(c) => &c.description,
            Self::Meter(c) => &c.description,
            Self::Group(c) => &c.description,
            Self::Arrangement(c) => &c.description,
            Self::Gallery(c) => &c.description,
            Self::Info(_) | Self::Search(_) => "",
        }
    }

    /// Optional stable backend identity used to reconcile dynamic [`Control::Group`] children across refreshes,
    /// even when generated labels renumber or share the same display text (`#362`).
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Toggle(c) => c.key.as_deref(),
            Self::Choice(c) => c.key.as_deref(),
            Self::Slider(c) => c.key.as_deref(),
            _ => None,
        }
    }

    /// Attach a stable backend identity key to a dynamic group child control (`#362`).
    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        let key = Some(key.into());
        match &mut self {
            Self::Toggle(c) => c.key = key,
            Self::Choice(c) => c.key = key,
            Self::Slider(c) => c.key = key,
            _ => {}
        }
        self
    }

    /// The Python control class's name (`Toggle`, `Choice` …), as the structure goldens write it.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Toggle(_) => "Toggle",
            Self::Choice(_) => "Choice",
            Self::Slider(_) => "Slider",
            Self::Text(_) => "Text",
            Self::Search(_) => "Search",
            Self::Items(_) => "Items",
            Self::Rows(_) => "Rows",
            Self::Action(_) => "Action",
            Self::Info(_) => "Info",
            Self::Meter(_) => "Meter",
            Self::Group(_) => "Group",
            Self::Arrangement(_) => "Arrangement",
            Self::Gallery(_) => "Gallery",
        }
    }
}

/// Builders with Python's keyword defaults, so pages read as the Python pages did.
pub mod build {
    use super::{
        Action, Arrangement, Choice, Control, Describe, Gallery, GalleryState, Get, Group, Info, Items, Options, Res,
        Row, Rows, Screen, Search, Set, Slider, Text, Toggle,
    };
    use std::rc::Rc;

    /// `c.Toggle(label, get, set, description)`.
    pub fn toggle(label: &str, get: Get<bool>, set: Set<bool>, description: &str) -> Control {
        Control::Toggle(Toggle { label: label.to_owned(), key: None, get, set, description: description.to_owned() })
    }

    /// `c.Choice(label, options, get, set, description)`.
    pub fn choice(
        label: &str,
        options: Get<Options>,
        get: Get<String>,
        set: Set<String>,
        description: &str,
    ) -> Control {
        Control::Choice(Choice {
            label: label.to_owned(),
            key: None,
            options,
            get,
            set,
            description: description.to_owned(),
        })
    }

    /// `c.Slider(label, minimum, maximum, step, get, set, unit=, description=)`.
    #[allow(clippy::too_many_arguments)] // Python's positional and keyword arguments, in order
    pub fn slider(
        label: &str,
        minimum: f64,
        maximum: f64,
        step: f64,
        get: Get<f64>,
        set: Set<f64>,
        unit: &str,
        description: &str,
    ) -> Control {
        Control::Slider(Slider {
            label: label.to_owned(),
            key: None,
            minimum,
            maximum,
            step,
            get,
            set,
            unit: unit.to_owned(),
            description: description.to_owned(),
            shown: None,
        })
    }

    /// `c.Text(label, get, set, placeholder=, description=)`.
    pub fn text(label: &str, get: Get<String>, set: Set<String>, placeholder: &str, description: &str) -> Control {
        Control::Text(Text {
            label: label.to_owned(),
            get,
            set,
            placeholder: placeholder.to_owned(),
            description: description.to_owned(),
            secret: false,
            file_picker: None,
            commit_on_blur: false,
        })
    }

    /// A [`Search`] field for the list below it; a `pinned` one stays above the page while that scrolls.
    pub fn search(label: &str, get: Get<String>, set: Set<String>, placeholder: &str, pinned: bool) -> Control {
        Control::Search(Search { label: label.to_owned(), get, set, placeholder: placeholder.to_owned(), pinned })
    }

    /// A [`Text`] field with a native `Browse…` file dialog filtered to `patterns`.
    pub fn file_text(
        label: &str,
        get: Get<String>,
        set: Set<String>,
        placeholder: &str,
        description: &str,
        dialog_title: &str,
        patterns: &[&str],
    ) -> Control {
        Control::Text(
            Text {
                label: label.to_owned(),
                get,
                set,
                placeholder: placeholder.to_owned(),
                description: description.to_owned(),
                secret: false,
                file_picker: None,
                commit_on_blur: false,
            }
            .file_picker(dialog_title, patterns),
        )
    }

    /// A [`Text`] field inside a multi-field form that saves on focus-leave as well as Enter.
    pub fn draft_text(
        label: &str,
        get: Get<String>,
        set: Set<String>,
        placeholder: &str,
        description: &str,
    ) -> Control {
        Control::Text(
            Text {
                label: label.to_owned(),
                get,
                set,
                placeholder: placeholder.to_owned(),
                description: description.to_owned(),
                secret: false,
                file_picker: None,
                commit_on_blur: false,
            }
            .commit_on_blur(),
        )
    }

    /// A masked password/key [`Text`] field that saves on focus-leave as well as Enter.
    pub fn draft_secret_text(
        label: &str,
        get: Get<String>,
        set: Set<String>,
        placeholder: &str,
        description: &str,
    ) -> Control {
        Control::Text(
            Text {
                label: label.to_owned(),
                get,
                set,
                placeholder: placeholder.to_owned(),
                description: description.to_owned(),
                secret: false,
                file_picker: None,
                commit_on_blur: false,
            }
            .secret()
            .commit_on_blur(),
        )
    }

    /// A file-picking [`Text`] field inside a multi-field form that saves on focus-leave as well as Browse/Enter.
    pub fn draft_file_text(
        label: &str,
        get: Get<String>,
        set: Set<String>,
        placeholder: &str,
        description: &str,
        dialog_title: &str,
        patterns: &[&str],
    ) -> Control {
        Control::Text(
            Text {
                label: label.to_owned(),
                get,
                set,
                placeholder: placeholder.to_owned(),
                description: description.to_owned(),
                secret: false,
                file_picker: None,
                commit_on_blur: false,
            }
            .file_picker(dialog_title, patterns)
            .commit_on_blur(),
        )
    }

    /// `c.Items(label, get, set, describe=, reorderable=, description=)` (no add button, "Add…" its label).
    pub fn items(
        label: &str,
        get: Get<Vec<String>>,
        set: Set<Vec<String>>,
        describe: Option<Describe>,
        reorderable: bool,
        description: &str,
    ) -> Control {
        Control::Items(Items {
            label: label.to_owned(),
            get,
            set,
            describe,
            add_label: "Add…".to_owned(),
            reorderable,
            description: description.to_owned(),
        })
    }

    /// `c.Rows(label, rows, empty, description)`; Python's default `empty` is "Nothing here".
    pub fn rows(label: &str, rows: Get<Vec<Row>>, empty: &str, description: &str) -> Control {
        Control::Rows(Rows {
            label: label.to_owned(),
            rows,
            empty: empty.to_owned(),
            description: description.to_owned(),
        })
    }

    /// `c.Action(label, run, description, destructive)`.
    pub fn action(label: &str, run: Get<Option<String>>, description: &str, destructive: bool) -> Control {
        Control::Action(Action { label: label.to_owned(), run, description: description.to_owned(), destructive })
    }

    /// `c.Info(label, get)`.
    pub fn info(label: &str, get: Get<String>) -> Control {
        Control::Info(Info { label: label.to_owned(), get })
    }

    /// `c.Group(label, controls, empty, description)`.
    pub fn group(label: &str, controls: Get<Vec<Control>>, empty: &str, description: &str) -> Control {
        Control::Group(Group {
            label: label.to_owned(),
            controls,
            empty: empty.to_owned(),
            description: description.to_owned(),
        })
    }

    /// `c.Arrangement(label, screens, move, description)`.
    pub fn arrangement(
        label: &str,
        screens: Get<Vec<Screen>>,
        r#move: Rc<dyn Fn(String, i64, i64) -> Res<()>>,
        description: &str,
    ) -> Control {
        Control::Arrangement(Arrangement {
            label: label.to_owned(),
            screens,
            r#move,
            select: None,
            description: description.to_owned(),
        })
    }

    /// Interactive display arrangement canvas with click-to-select and drag-to-place.
    pub fn interactive_arrangement(
        label: &str,
        screens: Get<Vec<Screen>>,
        r#move: Rc<dyn Fn(String, i64, i64) -> Res<()>>,
        select: Set<String>,
        description: &str,
    ) -> Control {
        Control::Arrangement(Arrangement {
            label: label.to_owned(),
            screens,
            r#move,
            select: Some(select),
            description: description.to_owned(),
        })
    }

    /// Visual wallpaper & live-wallpaper preview gallery.
    pub fn gallery(label: &str, state: Get<GalleryState>, set: Set<String>, description: &str) -> Control {
        Control::Gallery(Gallery { label: label.to_owned(), state, set, description: description.to_owned() })
    }

    /// Python's default `empty` for Rows and Group.
    pub const NOTHING_HERE: &str = "Nothing here";
}

/// A titled group of controls.
#[derive(Clone)]
pub struct Section {
    /// Its title (shown in capitals).
    pub title: String,
    /// Its controls.
    pub controls: Vec<Control>,
}

impl Section {
    /// A section.
    #[must_use]
    pub fn new(title: &str, controls: Vec<Control>) -> Self {
        Self { title: title.to_owned(), controls }
    }
}

/// The sections of one part of a page, read when the page is built.
pub type Sections = Rc<dyn Fn() -> Vec<Section>>;

/// A Settings page: Basic sections shown first, Advanced sections in an expandable area.
#[derive(Clone)]
pub struct PageSpec {
    /// Its id (`neodesk settings PAGE`).
    pub id: String,
    /// Its title.
    pub title: String,
    /// Its sidebar icon.
    pub icon: String,
    /// The Basic sections.
    pub basic: Sections,
    /// The Advanced sections (none: no expander).
    pub advanced: Sections,
    /// Optional hook called when the page is hidden, Settings closes, or a transient confirmation expires (`#391`).
    pub on_leave: Option<Rc<dyn Fn()>>,
}

impl PageSpec {
    /// A page with Basic and Advanced sections.
    pub fn new(
        id: &str,
        title: &str,
        icon: &str,
        basic: impl Fn() -> Vec<Section> + 'static,
        advanced: impl Fn() -> Vec<Section> + 'static,
    ) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            icon: icon.to_owned(),
            basic: Rc::new(basic),
            advanced: Rc::new(advanced),
            on_leave: None,
        }
    }

    /// A page with Basic sections only.
    pub fn basic_only(id: &str, title: &str, icon: &str, basic: impl Fn() -> Vec<Section> + 'static) -> Self {
        Self::new(id, title, icon, basic, Vec::new)
    }

    /// Attach a callback invoked when the page leaves view or a transient armed action expires (`#391`).
    #[must_use]
    pub fn with_on_leave(mut self, on_leave: impl Fn() + 'static) -> Self {
        self.on_leave = Some(Rc::new(on_leave));
        self
    }
}

/// Python's `f"{value:g}"`: a number in its shortest general form (6 significant digits).
#[must_use]
pub fn fmt_g(value: f64) -> String {
    neodesk_core::pyrepr::format_g(value)
}

/// Python's `round(value, digits)` (round half to even on the binary value, as Python rounds).
#[must_use]
pub fn round_to(value: f64, digits: usize) -> f64 {
    neodesk_core::pyrepr::round_digits(value, digits)
}
