// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's dialogs, after Files' `FilesystemOperationDialog.xaml` (the name-clash list with "Generate new
//! name", "Replace existing" and "Skip", and "Apply this action to all conflicting items"), its delete confirmation
//! with "Permanently delete", and the questions Windows asks (an item the Recycle Bin cannot take; a changed
//! extension). Each is a modal window over the File Explorer window; the answer comes back through a callback.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::operations::{Conflict, Resolution};

use crate::services::Palette;
use crate::strings;

const CHOICES: [&str; 3] = [strings::GENERATE_NEW_NAME, strings::REPLACE_EXISTING, strings::SKIP];
const DIALOG_WIDTH: i32 = 480;
const LIST_HEIGHT: i32 = 240;
const NAMES_SHOWN: usize = 10;

fn resolution(index: u32) -> Resolution {
    match index {
        1 => Resolution::Replace,
        2 => Resolution::Skip,
        _ => Resolution::KeepBoth,
    }
}

/// A modal dialog over `parent` with `title`, `body` and buttons (label, is-default); the callback gets the index
/// of the button pressed, or None when it was closed.
fn dialog(
    parent: &gtk::Window,
    title: &str,
    body: &gtk::Widget,
    buttons: &[(&str, bool)],
    done: impl Fn(Option<usize>) + 'static,
) -> gtk::Window {
    let window = gtk::Window::builder().transient_for(parent).modal(true).title(title).build();
    for class in parent.css_classes() {
        if class.starts_with("fluent-") {
            window.add_css_class(&class);
        }
    }
    fill(window, title, body, buttons, done)
}

/// Make `window` a dialog (see [`dialog`]) and show it.
fn fill(
    window: gtk::Window,
    title: &str,
    body: &gtk::Widget,
    buttons: &[(&str, bool)],
    done: impl Fn(Option<usize>) + 'static,
) -> gtk::Window {
    window.set_default_width(DIALOG_WIDTH);
    window.add_css_class("explorer-dialog");
    window.add_css_class("explorer");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("explorer-dialog-content");
    let top = gtk::Box::new(gtk::Orientation::Vertical, 0);
    top.add_css_class("explorer-dialog-top");
    top.set_vexpand(true);
    let heading = gtk::Label::new(Some(title));
    heading.add_css_class("explorer-dialog-title");
    heading.set_xalign(0.0);
    top.append(&heading);
    top.append(body);
    content.append(&top);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("explorer-dialog-buttons");
    row.set_homogeneous(true); // ContentDialog's buttons share its width
    let done = Rc::new(done);
    let answered = Rc::new(RefCell::new(false));
    for (index, (label, default)) in buttons.iter().enumerate() {
        let button = gtk::Button::with_label(label);
        button.set_hexpand(true);
        if *default {
            button.add_css_class("suggested-action");
        }
        let (done, answered, closing) = (Rc::clone(&done), Rc::clone(&answered), window.downgrade());
        button.connect_clicked(move |_| {
            answered.replace(true);
            done(Some(index));
            if let Some(window) = closing.upgrade() {
                window.close();
            }
        });
        row.append(&button);
        if *default {
            window.set_default_widget(Some(&button));
            // Enter answers with the default, as in Windows: the default button has the keyboard once shown
            let focus = button.downgrade();
            window.connect_map(move |_| {
                if let Some(button) = focus.upgrade() {
                    button.grab_focus();
                }
            });
        }
    }
    content.append(&row);
    window.set_child(Some(&content));
    window.connect_close_request(move |_| {
        if !answered.replace(true) {
            done(None);
        }
        glib::Propagation::Proceed
    });
    let escape = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let Some(window) = closing.upgrade()
        {
            window.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(escape);
    window.present();
    window
}

/// The name-clash dialog: one answer per conflict (in order), or None when cancelled.
pub fn conflicts(parent: &gtk::Window, conflicts: &[Conflict], done: impl Fn(Option<Vec<Resolution>>) + 'static) {
    let count = i64::try_from(conflicts.len()).unwrap_or(i64::MAX);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-dialog-body");
    let subtitle = gtk::Label::new(Some(&strings::format(strings::CONFLICTS_SUBTITLE, &[count])));
    subtitle.set_xalign(0.0);
    subtitle.set_wrap(true);
    body.append(&subtitle);
    let all = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let all_choice = gtk::DropDown::from_strings(&CHOICES);
    all_choice.update_property(&[gtk::accessible::Property::Label(strings::APPLY_TO_ALL)]);
    let apply = gtk::Button::with_label(strings::APPLY_TO_ALL);
    all.append(&all_choice);
    all.append(&apply);
    body.append(&all);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    let mut choices = Vec::new();
    for conflict in conflicts {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.add_css_class("explorer-conflict");
        let names = gtk::Box::new(gtk::Orientation::Vertical, 0);
        names.set_hexpand(true);
        let name = gtk::Label::new(Some(&conflict.source_info.name));
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let place = gtk::Label::new(conflict.target.parent().map(|p| p.file().parse_name().to_string()).as_deref());
        place.set_xalign(0.0);
        place.add_css_class("explorer-card-detail");
        place.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        names.append(&name);
        names.append(&place);
        let choice = gtk::DropDown::from_strings(&CHOICES);
        choice.update_property(&[gtk::accessible::Property::Label(&conflict.source_info.name)]);
        line.append(&names);
        line.append(&choice);
        list.append(&line);
        choices.push(choice);
    }
    let scroller = gtk::ScrolledWindow::builder().child(&list).min_content_height(LIST_HEIGHT).build();
    body.append(&scroller);
    let shared = Rc::new(choices);
    let for_all = Rc::clone(&shared);
    apply.connect_clicked(move |_| {
        for choice in for_all.iter() {
            choice.set_selected(all_choice.selected());
        }
    });
    let title = strings::format(strings::CONFLICTS_TITLE, &[count]);
    dialog(parent, &title, body.upcast_ref(), &[(strings::CANCEL, false), (strings::CONTINUE, true)], move |pressed| {
        if pressed == Some(1) {
            done(Some(shared.iter().map(|c| resolution(c.selected())).collect()));
        } else {
            done(None);
        }
    });
}

/// The delete confirmation (SET-FLD-10): the items, and "Permanently delete" (ticked for Shift+Delete or where
/// there is no Recycle Bin); the callback gets Some(permanently) when Delete was pressed.
pub fn confirm_delete(
    parent: &gtk::Window,
    names: &[String],
    permanently: bool,
    done: impl Fn(Option<bool>) + 'static,
) {
    let count = i64::try_from(names.len()).unwrap_or(i64::MAX);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-dialog-body");
    let mut shown: Vec<String> = names.iter().take(NAMES_SHOWN).cloned().collect();
    if names.len() > NAMES_SHOWN {
        shown.push("…".to_owned());
    }
    let list = gtk::Label::new(Some(&shown.join("\n")));
    list.set_xalign(0.0);
    list.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    body.append(&list);
    let check = gtk::CheckButton::with_label(strings::PERMANENTLY_DELETE);
    check.set_active(permanently);
    body.append(&check);
    let title = strings::format(strings::DELETE_ITEMS_TITLE, &[count]);
    dialog(parent, &title, body.upcast_ref(), &[(strings::CANCEL, false), (strings::DELETE, true)], move |pressed| {
        done((pressed == Some(1)).then(|| check.is_active()));
    });
}

/// A yes/no question; the callback gets whether Yes was pressed.
pub fn ask(parent: &gtk::Window, title: &str, question: &str, done: impl Fn(bool) + 'static) {
    let body = gtk::Label::new(Some(question));
    body.set_wrap(true);
    body.set_xalign(0.0);
    dialog(parent, title, body.upcast_ref(), &[(strings::NO, false), (strings::YES, true)], move |pressed| {
        done(pressed == Some(1));
    });
}

/// A message with an OK button (a failure, explained).
pub fn tell(parent: &gtk::Window, title: &str, message: &str) {
    dialog(parent, title, message_body(message).upcast_ref(), &[(strings::OK, true)], |_| {});
}

/// [`tell`] with no File Explorer window to show it over (nothing asked for could be opened), in `palette`'s colours.
pub fn tell_alone(app: &gtk::Application, palette: Palette, title: &str, message: &str) {
    let window = gtk::Window::builder().application(app).title(title).build();
    window.add_css_class(palette.class());
    fill(window, title, message_body(message).upcast_ref(), &[(strings::OK, true)], |_| {});
}

fn message_body(message: &str) -> gtk::Label {
    let body = gtk::Label::new(Some(message));
    body.set_wrap(true);
    body.set_xalign(0.0);
    body.set_selectable(true);
    body
}

/// "Choose another app" (OPS-19): every app for `content_type`, and "Always use this app".
pub fn choose_app(parent: &gtk::Window, content_type: &str, done: impl Fn(gio::AppInfo, bool) + 'static) {
    let mut apps = gio::AppInfo::recommended_for_type(content_type);
    for app in gio::AppInfo::all() {
        if app.should_show() && !apps.iter().any(|a| a.equal(&app)) {
            apps.push(app);
        }
    }
    let list = gtk::ListBox::new();
    for app in &apps {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        if let Some(icon) = app.icon() {
            line.append(&gtk::Image::from_gicon(&icon));
        }
        line.append(&gtk::Label::new(Some(&app.display_name())));
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(&app.display_name())]);
        list.append(&row);
    }
    if let Some(first) = list.row_at_index(0) {
        list.select_row(Some(&first));
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-dialog-body");
    body.append(&gtk::ScrolledWindow::builder().child(&list).min_content_height(LIST_HEIGHT).build());
    let always = gtk::CheckButton::with_label(strings::ALWAYS_USE);
    body.append(&always);
    dialog(
        parent,
        strings::CHOOSE_ANOTHER_APP,
        body.upcast_ref(),
        &[(strings::CANCEL, false), (strings::OK, true)],
        move |pressed| {
            if pressed == Some(1)
                && let Some(row) = list.selected_row()
                && let Some(app) = usize::try_from(row.index()).ok().and_then(|i| apps.get(i))
            {
                done(app.clone(), always.is_active());
            }
        },
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_choices_are_files_in_order() {
        use super::*;
        assert_eq!(CHOICES, ["Generate new name", "Replace existing", "Skip"]);
        assert_eq!(resolution(0), Resolution::KeepBoth);
        assert_eq!(resolution(1), Resolution::Replace);
        assert_eq!(resolution(2), Resolution::Skip);
    }
}
