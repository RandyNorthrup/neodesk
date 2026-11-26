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
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::operations::{Conflict, Resolution};

use crate::services::Palette;
use crate::strings;

const CHOICES: [&str; 3] = [strings::GENERATE_NEW_NAME, strings::REPLACE_EXISTING, strings::SKIP];
/// "Apply this action to all": the choices, after "Custom" (they are not all the same).
const CHOICES_FOR_ALL: [&str; 4] =
    [strings::CUSTOM, strings::GENERATE_NEW_NAME, strings::REPLACE_EXISTING, strings::SKIP];
const CHOICE_WIDTH: i32 = 200; // FilesystemOperationDialog.xaml's ComboBoxes
const CONFLICT_ICON: i32 = 48; // and its icons
const CONFLICT_WIDTH: i32 = 560;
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
    window.set_resizable(false); // its own size (a tiling compositor floats a window that has only one)
    window.add_css_class("explorer-dialog");
    window.add_css_class("explorer");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("explorer-dialog-content");
    content.set_size_request(DIALOG_WIDTH, -1);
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

fn drop_down(choices: &[&str], name: &str) -> gtk::DropDown {
    let choice = gtk::DropDown::from_strings(choices);
    choice.set_size_request(CHOICE_WIDTH, -1);
    choice.set_valign(gtk::Align::Center);
    choice.update_property(&[gtk::accessible::Property::Label(name)]);
    choice
}

/// One clash, as `FilesystemOperationDialog.xaml` has it: the icon, the name, where it comes from and goes to, and
/// what is done with it.
fn conflict_line(conflict: &Conflict, choice: &gtk::DropDown) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.add_css_class("explorer-conflict");
    let icon = neodesk_explorer_core::listing::item_at(&conflict.source.file())
        .map_or_else(|_| gio::ThemedIcon::new("text-x-generic").upcast(), |item| crate::views::icon_for(&item));
    let image = gtk::Image::from_gicon(&icon);
    image.set_pixel_size(CONFLICT_ICON);
    let names = gtk::Box::new(gtk::Orientation::Vertical, 0);
    names.add_css_class("explorer-conflict-names");
    names.set_hexpand(true);
    names.set_valign(gtk::Align::Center);
    let folder = |of: &Location| of.parent().map(|p| p.name()).unwrap_or_default();
    let name = gtk::Label::new(Some(&conflict.source_info.name));
    let way = format!("{} → {}", folder(&conflict.source), folder(&conflict.target));
    let way = gtk::Label::new(Some(&way));
    way.add_css_class("explorer-conflict-way");
    let full = |of: &Location| of.parent().map(|p| p.file().parse_name().to_string()).unwrap_or_default();
    way.set_tooltip_text(Some(&format!("{} → {}", full(&conflict.source), full(&conflict.target))));
    for label in [&name, &way] {
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        names.append(label);
    }
    line.append(&image);
    line.append(&names);
    line.append(choice);
    line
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
    all.add_css_class("explorer-conflict-all");
    let apply = gtk::Label::new(Some(strings::APPLY_TO_ALL));
    wraps(&apply);
    apply.set_xalign(0.0);
    let for_all = drop_down(&CHOICES_FOR_ALL, strings::APPLY_TO_ALL);
    for_all.set_selected(1); // each starts with a new name
    all.append(&apply);
    all.append(&for_all);
    body.append(&all);
    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.add_css_class("explorer-dialog-line");
    body.append(&line);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    let mut choices = Vec::new();
    for conflict in conflicts {
        let choice = drop_down(&CHOICES, &conflict.source_info.name);
        let row = gtk::ListBoxRow::builder().child(&conflict_line(conflict, &choice)).focusable(false).build();
        row.set_activatable(false);
        list.append(&row);
        choices.push(choice);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(LIST_HEIGHT)
        .build();
    body.append(&scroller);
    body.set_size_request(CONFLICT_WIDTH, -1);
    let shared = Rc::new(choices);
    let each = Rc::clone(&shared);
    for_all.connect_selected_notify(move |all| {
        if let Some(index) = all.selected().checked_sub(1) {
            for choice in each.iter() {
                choice.set_selected(index);
            }
        }
    });
    for choice in shared.iter() {
        let (each, for_all) = (Rc::clone(&shared), for_all.downgrade());
        choice.connect_selected_notify(move |choice| {
            let same = each.iter().all(|c| c.selected() == choice.selected());
            if let Some(for_all) = for_all.upgrade() {
                for_all.set_selected(if same { choice.selected() + 1 } else { 0 });
            }
        });
    }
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
    first: Option<&Location>,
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
    list.set_max_width_chars(1);
    list.set_hexpand(true);
    list.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    body.append(&list);
    let check = gtk::CheckButton::with_label(strings::PERMANENTLY_DELETE);
    check.set_active(permanently);
    check.set_halign(gtk::Align::Start);
    body.append(&check);
    if let Some(first) = first {
        only_permanently_without_a_bin(&check, first);
    }
    let title = strings::format(strings::DELETE_ITEMS_TITLE, &[count]);
    dialog(parent, &title, body.upcast_ref(), &[(strings::CANCEL, false), (strings::DELETE, true)], move |pressed| {
        done((pressed == Some(1)).then(|| check.is_active()));
    });
}

/// Files lets the box be unticked only where there is a Recycle Bin (`FilesystemHelpers.cs`: `canBeSentToBin`). Asked of
/// the system once the dialog is up, which it must not keep waiting.
fn only_permanently_without_a_bin(check: &gtk::CheckButton, item: &Location) {
    let check = check.downgrade();
    item.file().query_info_async(
        gio::FILE_ATTRIBUTE_ACCESS_CAN_TRASH,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        glib::Priority::DEFAULT,
        gio::Cancellable::NONE,
        move |info| {
            let known = |info: &gio::FileInfo| info.has_attribute(gio::FILE_ATTRIBUTE_ACCESS_CAN_TRASH);
            let cannot = info.is_ok_and(|i| known(&i) && !i.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_TRASH));
            if let Some(check) = check.upgrade().filter(|_| cannot) {
                check.set_active(true);
                check.set_sensitive(false);
            }
        },
    );
}

/// A yes/no question; the callback gets whether Yes was pressed.
pub fn ask(parent: &gtk::Window, title: &str, question: &str, done: impl Fn(bool) + 'static) {
    let body = gtk::Label::new(Some(question));
    wraps(&body);
    body.set_xalign(0.0);
    dialog(parent, title, body.upcast_ref(), &[(strings::NO, false), (strings::YES, true)], move |pressed| {
        done(pressed == Some(1));
    });
}

/// A message with an OK button (a failure, explained).
pub fn tell(parent: &gtk::Window, title: &str, message: &str) {
    let _ = message_over(parent, title, message); // it closes itself
}

/// `FileTooLargeDialog.xaml`: `title`, and the paths in a list (300 high at most), with an OK button.
pub fn tell_paths(parent: &gtk::Window, title: &str, paths: &[String]) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("explorer-dialog-paths");
    for path in paths {
        let line = message_body(path);
        line.add_css_class("explorer-dialog-path");
        // the TextBlock's Padding="4" (a label has no padding of its own outside the stylesheet)
        line.set_margin_top(PATH_PADDING);
        line.set_margin_bottom(PATH_PADDING);
        line.set_margin_start(PATH_PADDING);
        line.set_margin_end(PATH_PADDING);
        list.append(&line);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(PATHS_HIGH)
        .child(&list)
        .build();
    let _ = dialog(parent, title, scroller.upcast_ref(), &[(strings::OK, true)], |_| {});
}

/// `FileTooLargeDialog.xaml`'s list: `MaxHeight="300"`.
const PATHS_HIGH: i32 = 300;
/// `FileTooLargeDialog.xaml`'s lines: `Padding="4"`.
const PATH_PADDING: i32 = 4;

/// [`tell`], the message kept so that it can say something else.
pub fn message_over(parent: &gtk::Window, title: &str, message: &str) -> Message {
    let body = message_body(message);
    let window = dialog(parent, title, body.upcast_ref(), &[(strings::OK, true)], |_| {});
    Message { window: window.downgrade(), body: body.downgrade() }
}

/// A message on screen.
pub struct Message {
    window: glib::WeakRef<gtk::Window>,
    body: glib::WeakRef<gtk::Label>,
}

impl Message {
    /// Say `message` in it instead, if it is still there; whether it was.
    #[must_use]
    pub fn say(&self, message: &str) -> bool {
        match (self.window.upgrade().filter(WidgetExt::is_visible), self.body.upgrade()) {
            (Some(window), Some(body)) => {
                body.set_text(message);
                window.present();
                true
            }
            _ => false,
        }
    }
}

/// [`tell`] with no File Explorer window to show it over (nothing asked for could be opened), in `palette`'s colours.
pub fn tell_alone(app: &gtk::Application, palette: Palette, title: &str, message: &str) -> Message {
    let window = gtk::Window::builder().application(app).title(title).build();
    window.add_css_class(palette.class());
    let body = message_body(message);
    let window = fill(window, title, body.upcast_ref(), &[(strings::OK, true)], |_| {});
    Message { window: window.downgrade(), body: body.downgrade() }
}

/// Wrap `label` at its dialog's width (its text alone would make the dialog as wide as itself).
fn wraps(label: &gtk::Label) {
    crate::views::wraps(label);
    label.set_max_width_chars(1);
    label.set_hexpand(true);
}

fn message_body(message: &str) -> gtk::Label {
    let body = gtk::Label::new(Some(message));
    wraps(&body);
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
