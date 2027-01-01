// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A modal glass prompt for agents (network passwords, Bluetooth pairing codes).
//!
//! It takes the keyboard exclusively and stays until answered: a request arriving on its own must not vanish on a
//! stray click. The dimmed backdrop (`neodesk-scrim`) covers the whole output and the card is centred on it; the
//! backdrop was only as large as the card, a dark square that showed past its rounded corners on a light wallpaper. [`Prompt::ask`] shows one question and calls back with the answer (None when cancelled); requests
//! that arrive while one is open wait their turn.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};

use super::{a11y, glass, layer};

/// The prompt's width.
pub const WIDTH_PX: i32 = 420;

/// One text field of a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Its key in the answer.
    pub key: String,
    /// Its label.
    pub label: String,
    /// Hidden text (a password).
    pub secret: bool,
    /// What it starts with.
    pub value: String,
}

/// What the user entered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Each field's text, by key.
    pub values: Vec<(String, String)>,
    /// The "Save password" switch.
    pub remember: bool,
}

/// A prompt to show.
pub struct Question {
    /// Its heading.
    pub title: String,
    /// The text under it.
    pub message: String,
    /// Its fields.
    pub fields: Vec<Field>,
    /// The confirm button's label.
    pub confirm_label: String,
    /// The other button's label.
    pub cancel_label: String,
    /// Confirming loses something: the other button has the keyboard, so that Enter does not do it by accident.
    pub danger: bool,
    /// A "Save password" switch when set.
    pub remember_label: Option<String>,
    /// Told the answer (None: cancelled).
    pub on_answer: Box<dyn Fn(Option<Answer>)>,
}

enum Entry {
    Plain(gtk::Entry),
    Secret(gtk::PasswordEntry),
}

impl Entry {
    fn text(&self) -> String {
        match self {
            Self::Plain(entry) => entry.text().to_string(),
            Self::Secret(entry) => entry.text().to_string(),
        }
    }
}

struct State {
    queue: VecDeque<Rc<Question>>,
    current: Option<Rc<Question>>,
    entries: Vec<(String, Entry)>,
    remember: Option<gtk::Switch>,
}

/// Shows questions one after another.
#[derive(Clone)]
pub struct Prompt {
    window: gtk::Window,
    state: Rc<RefCell<State>>,
}

impl Default for Prompt {
    fn default() -> Self {
        Self::new()
    }
}

impl Prompt {
    /// Create the (hidden) prompt surface.
    #[must_use]
    pub fn new() -> Self {
        let window = gtk::Window::builder().title("NeoDesk prompt").build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, "neodesk-prompt", Layer::Overlay, KeyboardMode::Exclusive);
        layer::anchor(&window, &layer::ALL_EDGES, &[]);
        layer::cover_others(&window);
        let prompt = Self {
            window,
            state: Rc::new(RefCell::new(State {
                queue: VecDeque::new(),
                current: None,
                entries: Vec::new(),
                remember: None,
            })),
        };
        let keys = gtk::EventControllerKey::new();
        let this = prompt.clone();
        keys.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gtk::gdk::Key::Escape {
                this.finish(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        prompt.window.add_controller(keys);
        let this = prompt.clone();
        prompt.window.connect_close_request(move |_| {
            this.finish(false); // closed with the keyboard, like any window: the surface itself stays for the next one
            glib::Propagation::Stop
        });
        prompt
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    /// Show `question` now, or after the ones before it.
    pub fn ask(&self, question: Rc<Question>) {
        let idle = {
            let mut state = self.state.borrow_mut();
            state.queue.push_back(question);
            state.current.is_none()
        };
        if idle {
            self.next();
        }
    }

    /// Drop `question` without answering (the asker gave up).
    pub fn withdraw(&self, question: &Rc<Question>) {
        let was_current = {
            let mut state = self.state.borrow_mut();
            state.queue.retain(|q| !Rc::ptr_eq(q, question));
            let current = state.current.as_ref().is_some_and(|c| Rc::ptr_eq(c, question));
            if current {
                state.current = None;
            }
            current
        };
        if was_current {
            self.window.set_visible(false);
            self.next();
        }
    }

    fn next(&self) {
        let Some(question) = self.state.borrow_mut().queue.pop_front() else { return };
        self.state.borrow_mut().current = Some(Rc::clone(&question));
        let (sheet, body) = glass::sheet(&question.title);
        sheet.set_size_request(WIDTH_PX, -1);
        if !question.message.is_empty() {
            body.append(&gtk::Label::builder().label(question.message.as_str()).xalign(0.0).wrap(true).build());
        }
        let mut entries = Vec::new();
        let mut first_focus: Option<gtk::Widget> = None;
        for item in &question.fields {
            body.append(&gtk::Label::builder().label(item.label.as_str()).xalign(0.0).build());
            let (widget, entry): (gtk::Widget, Entry) = if item.secret {
                let entry = gtk::PasswordEntry::builder().show_peek_icon(true).build();
                entry.set_text(&item.value);
                let this = self.clone();
                entry.connect_activate(move |_| this.finish(true));
                (entry.clone().upcast(), Entry::Secret(entry))
            } else {
                let entry = gtk::Entry::new();
                entry.set_text(&item.value);
                let this = self.clone();
                entry.connect_activate(move |_| this.finish(true));
                (entry.clone().upcast(), Entry::Plain(entry))
            };
            a11y::name(&widget, &item.label, None);
            body.append(&widget);
            first_focus.get_or_insert_with(|| widget.clone());
            entries.push((item.key.clone(), entry));
        }
        let mut remember = None;
        if let Some(label) = &question.remember_label {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.append(&gtk::Label::builder().label(label.as_str()).hexpand(true).xalign(0.0).build());
            let switch = gtk::Switch::builder().active(true).build();
            a11y::name(&switch, label, None);
            row.append(&switch);
            body.append(&row);
            remember = Some(switch);
        }
        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label(&question.cancel_label);
        let this = self.clone();
        cancel.connect_clicked(move |_| this.finish(false));
        let confirm = gtk::Button::with_label(&question.confirm_label);
        let this = self.clone();
        confirm.connect_clicked(move |_| this.finish(true));
        if question.danger {
            confirm.add_css_class("destructive-action");
            first_focus.get_or_insert_with(|| cancel.clone().upcast());
        }
        buttons.append(&cancel);
        buttons.append(&confirm);
        body.append(&buttons);
        let centre = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build(); // fills the window
        centre.add_css_class("neodesk-scrim");
        sheet.set_halign(gtk::Align::Center);
        sheet.set_valign(gtk::Align::Center);
        sheet.set_vexpand(true);
        centre.append(&sheet);
        {
            let mut state = self.state.borrow_mut();
            state.entries = entries;
            state.remember = remember;
        }
        self.window.set_child(Some(&centre));
        self.window.present();
        first_focus.unwrap_or_else(|| confirm.upcast()).grab_focus();
    }

    fn finish(&self, confirmed: bool) {
        let (question, answer) = {
            let mut state = self.state.borrow_mut();
            let Some(question) = state.current.take() else { return };
            let answer = confirmed.then(|| Answer {
                values: state.entries.iter().map(|(key, entry)| (key.clone(), entry.text())).collect(),
                remember: state.remember.as_ref().is_some_and(gtk::Switch::is_active),
            });
            (question, answer)
        };
        self.window.set_visible(false);
        (question.on_answer)(answer);
        self.next();
    }
}
