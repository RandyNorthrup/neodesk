// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What crosses between Settings' thread (pages, controls, backends) and GTK's thread (the window and its widgets).
//!
//! The Python page called its controls' functions from GTK's main loop; a backend that waited (a D-Bus service, a
//! `pw-dump`, an administrator prompt) froze every surface of the warm host. Here the controls stay on Settings'
//! own thread and GTK's thread sees only plain data: a page's layout ([`PageView`]), what its controls read
//! ([`Reading`]) and what to do on screen ([`Effect`]); it sends back what the user did ([`Command`]). The order of
//! everything is the Python page's: a refresh reads every control in the order the page was built, and its first
//! problem is shown.

use neodesk_core::config::{AppearanceConfig, Config};
use neodesk_core::theme::model::Theme;

use super::controls::{GalleryState, Level, Screen};

/// A control's number within its page (unique for the page's life, in the order controls were built).
pub type ControlId = u64;
/// A row action's number within its page.
pub type ActionId = u64;
/// A prompt question's number.
pub type QuestionId = u64;

/// What a control is, and what it shows that never changes.
#[derive(Debug, Clone)]
pub enum Kind {
    /// An on/off switch.
    Toggle,
    /// A menu.
    Choice,
    /// A slider.
    Slider {
        /// The lowest value.
        minimum: f64,
        /// The highest value.
        maximum: f64,
        /// The step.
        step: f64,
        /// Written after the value.
        unit: String,
    },
    /// A text field.
    Text {
        /// Shown while empty.
        placeholder: String,
        /// Mask typed characters (password/key entry with reveal eye).
        secret: bool,
        /// Optional native file picker (`(dialog_title, glob_patterns)`).
        file_picker: Option<(String, Vec<String>)>,
        /// Save text automatically when the field loses focus.
        commit_on_blur: bool,
    },
    /// A search field.
    Search {
        /// Shown while empty.
        placeholder: String,
        /// It stays above the page while the list scrolls.
        pinned: bool,
    },
    /// An editable list.
    Items {
        /// Up and down buttons.
        reorderable: bool,
    },
    /// A live list.
    Rows {
        /// Shown when there are none.
        empty: String,
    },
    /// A button.
    Action {
        /// Drawn as a dangerous action.
        destructive: bool,
    },
    /// A read-only value.
    Info,
    /// A live level.
    Meter {
        /// Where the level is.
        level: Level,
    },
    /// Controls that come and go.
    Group {
        /// Shown when there are none.
        empty: String,
    },
    /// Screens to drag.
    Arrangement,
    /// Visual preview gallery (wallpapers & live wallpapers).
    Gallery,
}

/// One control as the window builds it.
#[derive(Debug, Clone)]
pub struct ControlView {
    /// Its number.
    pub id: ControlId,
    /// Its label.
    pub label: String,
    /// The line under the label ("" for none).
    pub description: String,
    /// What it is.
    pub kind: Kind,
}

/// A titled group of controls.
#[derive(Debug, Clone)]
pub struct SectionView {
    /// Its title.
    pub title: String,
    /// Its controls.
    pub controls: Vec<ControlView>,
}

/// A page as the window builds it.
#[derive(Debug, Clone)]
pub struct PageView {
    /// Its id.
    pub id: String,
    /// Its title.
    pub title: String,
    /// The Basic sections.
    pub basic: Vec<SectionView>,
    /// The Advanced sections (empty: no expander).
    pub advanced: Vec<SectionView>,
}

/// A row action's button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowActionView {
    /// Its number (what the window sends back).
    pub id: ActionId,
    /// Its label.
    pub label: String,
    /// The field's placeholder (None: no field).
    pub text_hint: Option<String>,
    /// The field hides what is typed.
    pub secret: bool,
    /// Drawn as a dangerous action.
    pub destructive: bool,
}

/// One line of a live list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowView {
    /// Its title.
    pub title: String,
    /// The line under it.
    pub detail: String,
    /// Its buttons.
    pub actions: Vec<RowActionView>,
    /// A symbolic icon ("" for none).
    pub icon: String,
    /// An app's icon ("" for none).
    pub app_icon: String,
}

/// What a control read.
#[derive(Debug, Clone)]
pub enum Value {
    /// A switch's state.
    Toggle(bool),
    /// A menu's options and current value.
    Choice {
        /// (value, label) pairs.
        options: Vec<(String, String)>,
        /// The current value, or the problem reading it (the Python page had put the new options in by then).
        current: Result<String, String>,
    },
    /// A slider's value.
    Slider(f64),
    /// A text field's text (None: the field was being typed in, so it was not read).
    Text(Option<String>),
    /// An editable list's items and how each reads.
    Items(Vec<(String, String)>),
    /// A live list's rows.
    Rows(Vec<RowView>),
    /// A read-only value.
    Info(String),
    /// A group's controls (when the set changed) and what each read, in order; reading stopped at the first problem.
    Group {
        /// The new set of controls (None: the same labels as before, so the widgets stay).
        rebuilt: Option<Vec<ControlView>>,
        /// What each control read, until a problem.
        children: Vec<(ControlId, Value)>,
        /// The problem that stopped the reading.
        problem: Option<String>,
    },
    /// The screens.
    Arrangement(Vec<Screen>),
    /// Visual preview gallery state.
    Gallery(GalleryState),
    /// The control's row is not shown now (a control shown only for some screens); nothing else was read.
    Hidden,
}

/// A page status message, distinguishing normal confirmation/success feedback from errors (`#124`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    /// Text shown to the user.
    pub text: String,
    /// `true` when reporting a failure/error (styled in red); `false` for informational/success notices.
    pub is_error: bool,
}

impl StatusMessage {
    /// A neutral/success status notice.
    #[must_use]
    pub fn info(text: String) -> Self {
        Self { text, is_error: false }
    }

    /// An error status notice.
    #[must_use]
    pub fn error(text: String) -> Self {
        Self { text, is_error: true }
    }
}

/// What to do with a page's status line before a reading is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Leave it as it is (a plain refresh).
    Keep,
    /// Show this (Some) or hide it (None): the outcome of a change.
    Set(Option<StatusMessage>),
}

/// One control's reading in a refresh: its value, or the problem that kept it from being read.
pub type Reading = (ControlId, Result<Value, String>);

/// One indexed setting row from a page, used by Settings search (`#314`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchItem {
    /// Page id (`"accessibility"`, `"display"`, …).
    pub page_id: String,
    /// Page display title.
    pub page_title: String,
    /// Page icon name.
    pub page_icon: String,
    /// Section title containing the setting row.
    pub section: String,
    /// Control label.
    pub label: String,
    /// Control description (`""` for none).
    pub description: String,
    /// Whether the setting row lives inside the page's `"Advanced"` expander.
    pub advanced: bool,
}

/// What the user did, or the window asks, sent to Settings' thread.
#[derive(Debug, Clone)]
pub enum Command {
    /// Build `page` (its layout comes back as [`Effect::Page`]).
    Build(String),
    /// Build the full search index across every Settings page (`#314`).
    Index,
    /// Read every control of `page`; `editing` are the text fields being typed in.
    Refresh {
        /// The page.
        page: String,
        /// Fields not to read.
        editing: Vec<ControlId>,
    },
    /// Apply `input` to a control (then the page is read again).
    Set {
        /// The page.
        page: String,
        /// The control.
        control: ControlId,
        /// What to apply.
        input: Input,
        /// Fields not to read afterwards.
        editing: Vec<ControlId>,
    },
    /// Press an Action button (its message comes back; the page is not read again, as in the Python page).
    Press {
        /// The page.
        page: String,
        /// The button.
        control: ControlId,
    },
    /// Press a row's button with the row's text (then the page is read again).
    RowAction {
        /// The page.
        page: String,
        /// The button.
        action: ActionId,
        /// What is in the row's field ("" without one).
        text: String,
        /// Fields not to read afterwards.
        editing: Vec<ControlId>,
    },
    /// The page came on screen or went off it (live readings run only while it is on).
    Shown {
        /// The page.
        page: String,
        /// On screen.
        shown: bool,
    },
    /// Disarm any transient two-step confirmation on `page`, clear its notice, and refresh (`#391`).
    Disarm {
        /// The page.
        page: String,
        /// Fields not to read afterwards.
        editing: Vec<ControlId>,
    },
    /// The user answered (or dismissed: None) a prompt.
    Answer {
        /// The question.
        question: QuestionId,
        /// The answer.
        answer: Option<Answer>,
    },
}

/// A value the user gave a control.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A switch's state.
    Bool(bool),
    /// A menu's value or a field's text.
    Text(String),
    /// A slider's value.
    Number(f64),
    /// An editable list's new items.
    List(Vec<String>),
    /// A screen dropped at (x, y).
    Move(String, i64, i64),
    /// A screen clicked to select it.
    Select(String),
}

/// A prompt's text field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldView {
    /// Its key in the answer.
    pub key: String,
    /// Its label.
    pub label: String,
    /// Hides what is typed.
    pub secret: bool,
    /// What it starts with.
    pub value: String,
}

/// A prompt to show (`neodesk.ui.prompt.Question`, without its callback: the answer goes back as a command).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionView {
    /// Its heading.
    pub title: String,
    /// The text under it.
    pub message: String,
    /// Its fields.
    pub fields: Vec<FieldView>,
    /// The confirm button.
    pub confirm_label: String,
    /// A "Save password" switch when set.
    pub remember_label: Option<String>,
}

/// What the user entered in a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Each field's text, by key.
    pub values: Vec<(String, String)>,
    /// The "Save password" switch.
    pub remember: bool,
}

impl Answer {
    /// The text of the field `key` ("" when there is none).
    #[must_use]
    pub fn value(&self, key: &str) -> String {
        self.values.iter().find(|(k, _)| k == key).map_or_default(|(_, v)| v.clone())
    }
}

/// What Settings' thread asks GTK's thread to do.
#[derive(Debug)]
pub enum Effect {
    /// A page's layout, built.
    Page(PageView),
    /// The complete list of indexed setting rows across every page (`#314`).
    SearchIndex(Vec<SearchItem>),
    /// Updated search items for a single rebuilt page (keeps hardware-adaptive pages live in search).
    PageSearchItems {
        /// The page id.
        page: String,
        /// The page's current setting rows.
        items: Vec<SearchItem>,
    },
    /// A page's controls read, after its status line was set.
    Readings {
        /// The page.
        page: String,
        /// The page's status line first.
        message: Status,
        /// What each control read, in the page's order (empty: nothing was read).
        readings: Vec<Reading>,
    },
    /// Show (or hide) `page`'s status line.
    PageMessage(String, Option<StatusMessage>),
    /// Show a message on the page on show (an operation that finished later).
    Notify(String),
    /// The system changed under Settings: read the page on show again, if Settings is open.
    Changed,
    /// The config was saved: the running surfaces follow it (`Desktop.on_config_changed`).
    ConfigSaved(Box<Config>),
    /// Restyle NeoDesk's own surfaces (a theme or glass chosen on the Appearance page).
    Restyle(Box<Theme>, Box<AppearanceConfig>),
    /// Show a prompt.
    Ask(QuestionId, QuestionView),
    /// Drop a prompt without an answer (the asker gave up).
    Withdraw(QuestionId),
}
