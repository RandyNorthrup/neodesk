// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A question over an app's window, as `NeoDesk`'s apps ask one: what it is about, an explanation, and the answers side
//! by side. The app behind it waits.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::theme::render::neodesk_css::APP_CHROME_CLASS;

const WIDTH: i32 = 420;
const MARGIN: i32 = 20;
const SPACING: i32 = 10;

/// Ask over `parent`. `answers` are the labels of the buttons (`_` before the letter that chooses one with Alt); Enter
/// gives the first. `done` gets the number of the answer, or `None` when the question was closed without one.
pub fn ask(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    text: &str,
    answers: &[&str],
    done: impl FnOnce(Option<usize>) + 'static,
) -> gtk::Window {
    let window = gtk::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(title)
        .resizable(false)
        .accessible_role(gtk::AccessibleRole::AlertDialog)
        .css_classes([APP_CHROME_CLASS, "question"])
        .build();
    window.update_property(&[gtk::accessible::Property::Label(title), gtk::accessible::Property::Description(text)]);
    window.set_titlebar(Some(&gtk::Box::builder().visible(false).build())); // the question says what it is about

    let content = gtk::Box::new(gtk::Orientation::Vertical, SPACING);
    content.set_size_request(WIDTH, -1);
    for set_margin in
        [gtk::Box::set_margin_top, gtk::Box::set_margin_bottom, gtk::Box::set_margin_start, gtk::Box::set_margin_end]
    {
        set_margin(&content, MARGIN);
    }
    content.append(&label(title, "question-title"));
    content.append(&label(text, "question-text"));

    let buttons = gtk::Box::builder().spacing(SPACING).homogeneous(true).margin_top(SPACING).build();
    let done = RefCell::new(Some(done));
    let finish = std::rc::Rc::new(move |answer: Option<usize>| {
        let done = done.borrow_mut().take();
        if let Some(done) = done {
            done(answer);
        }
    });
    for (index, answer) in answers.iter().enumerate() {
        let button = gtk::Button::builder().label(*answer).use_underline(true).hexpand(true).build();
        let (finish, closing) = (std::rc::Rc::clone(&finish), window.downgrade());
        button.connect_clicked(move |_| {
            if let Some(window) = closing.upgrade() {
                window.destroy(); // before the answer: what it does may ask again
            }
            finish(Some(index));
        });
        buttons.append(&button);
        if index == 0 {
            button.add_css_class("suggested-action");
            window.set_default_widget(Some(&button));
            GtkWindowExt::set_focus(&window, Some(&button));
        }
    }
    content.append(&buttons);
    window.set_child(Some(&gtk::WindowHandle::builder().child(&content).build()));

    window.connect_close_request(move |_| {
        finish(None);
        glib::Propagation::Proceed
    });
    let keys = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| match closing.upgrade() {
        Some(window) if key == gdk::Key::Escape => {
            window.close();
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    });
    window.add_controller(keys);
    window.present();
    window
}

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(1)
        .hexpand(true)
        .xalign(0.0)
        .css_classes([class])
        .build()
}
