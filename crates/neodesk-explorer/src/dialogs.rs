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
    staying(parent, title, body, buttons, move |pressed| {
        done(pressed);
        true
    })
}

/// A dialog as [`dialog`] makes it, which a button closes only when the callback says so (Windows' Format dialog
/// stays while its Start is asked about).
pub fn staying(
    parent: &gtk::Window,
    title: &str,
    body: &gtk::Widget,
    buttons: &[(&str, bool)],
    done: impl Fn(Option<usize>) -> bool + 'static,
) -> gtk::Window {
    let window = gtk::Window::builder().transient_for(parent).modal(true).title(title).build();
    for class in parent.css_classes() {
        if class.starts_with("fluent-") {
            window.add_css_class(&class);
        }
    }
    fill(window, title, body, buttons, done)
}

/// Make `window` a dialog (see [`staying`]) and show it.
fn fill(
    window: gtk::Window,
    title: &str,
    body: &gtk::Widget,
    buttons: &[(&str, bool)],
    done: impl Fn(Option<usize>) -> bool + 'static,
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
            if done(Some(index))
                && let Some(window) = closing.upgrade()
            {
                answered.replace(true);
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
    let folder = |of: &Location| of.parent().map_or_default(|p| p.name());
    let name = gtk::Label::new(Some(&conflict.source_info.name));
    let way = format!("{} → {}", folder(&conflict.source), folder(&conflict.target));
    let way = gtk::Label::new(Some(&way));
    way.add_css_class("explorer-conflict-way");
    let full = |of: &Location| of.parent().map_or_default(|p| p.file().parse_name().to_string());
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

/// A question with `ok` (the default) and Cancel, as a Windows message box asks it; the callback gets whether `ok`
/// was pressed.
pub fn confirm(parent: &gtk::Window, title: &str, question: &str, ok: &str, done: impl Fn(bool) + 'static) {
    let body = gtk::Label::new(Some(question));
    wraps(&body);
    body.set_xalign(0.0);
    dialog(parent, title, body.upcast_ref(), &[(ok, true), (strings::CANCEL, false)], move |pressed| {
        done(pressed == Some(0));
    });
}

/// A message with an OK button (a failure, explained).
pub fn tell(parent: &gtk::Window, title: &str, message: &str) {
    let _ = message_over(parent, title, message); // it closes itself
}

/// One kind of new item in "Create a new item": its icon, name and what it makes.
pub struct NewKind {
    /// Its icon.
    pub icon: gio::Icon,
    /// Its name ("Folder", "Text Document").
    pub header: String,
    /// What it makes ("Creates an empty folder", ".txt").
    pub subheader: String,
}

/// `AddItemDialog.xaml` (Ctrl+Shift+I): "Create a new item", "Choose a type for this new item below", then a list
/// 400 wide of the kinds, each 50 high (a 24 px icon, its name, and in grey what it makes); choosing one closes it.
pub fn add_item(parent: &gtk::Window, kinds: &[NewKind], done: impl Fn(usize) + 'static) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, ADD_ROW_SPACING);
    let description = gtk::Label::new(Some(strings::CHOOSE_A_TYPE));
    description.set_xalign(0.0);
    body.append(&description);
    let list = gtk::ListBox::new();
    list.add_css_class("explorer-add-item-list");
    list.set_size_request(ADD_LIST_WIDTH, -1);
    list.set_halign(gtk::Align::Start);
    list.set_activate_on_single_click(true);
    for kind in kinds {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.set_size_request(-1, ADD_ROW_HEIGHT);
        let image = gtk::Image::from_gicon(&kind.icon);
        image.set_pixel_size(ADD_ICON);
        image.set_margin_end(ADD_ICON_GAP);
        line.append(&image);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
        words.set_valign(gtk::Align::Center);
        let header = gtk::Label::new(Some(&kind.header));
        header.set_xalign(0.0);
        let subheader = gtk::Label::new(Some(&kind.subheader));
        subheader.set_xalign(0.0);
        subheader.add_css_class("explorer-add-item-subheader");
        words.append(&header);
        words.append(&subheader);
        line.append(&words);
        let row = gtk::ListBoxRow::builder().child(&line).build();
        row.update_property(&[gtk::accessible::Property::Label(&kind.header)]);
        list.append(&row);
    }
    let window = dialog(parent, strings::CREATE_A_NEW_ITEM, body.upcast_ref(), &[(strings::CANCEL, false)], |_| {});
    body.append(&list);
    let closing = window.downgrade();
    list.connect_row_activated(move |_, row| {
        let Ok(index) = usize::try_from(row.index()) else { return };
        if let Some(window) = closing.upgrade() {
            window.close();
        }
        done(index);
    });
    // AddItemDialog_Loaded: the list has the keyboard
    if let Some(first) = list.row_at_index(0) {
        first.grab_focus();
    }
}

/// `AddItemDialog.xaml`'s list: 400 wide, rows 50 high, 24 px icons 10 from the text; the grid's `RowSpacing` 25.
const ADD_LIST_WIDTH: i32 = 400;
const ADD_ROW_HEIGHT: i32 = 50;
const ADD_ICON: i32 = 24;
const ADD_ICON_GAP: i32 = 10;
const ADD_ROW_SPACING: i32 = 25;
/// `DynamicDialog.xaml`: `RowSpacing` 20; `GetFor_CreateItemDialog`'s box: `MinWidth` 300.
const NAME_ROW_SPACING: i32 = 20;
const NAME_WIDTH: i32 = 300;

/// `DynamicDialogFactory.GetFor_CreateItemDialog`: "Create new {kind}", "Enter an item name", and a name box; Create
/// can be pressed only for a name `valid` allows, and an invalid one is pointed out (its `TeachingTip`).
pub fn name_item(
    parent: &gtk::Window,
    kind: &str,
    valid: impl Fn(&str) -> bool + 'static,
    done: impl Fn(String) + 'static,
) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, NAME_ROW_SPACING);
    let subtitle = gtk::Label::new(Some(strings::ENTER_AN_ITEM_NAME));
    subtitle.set_xalign(0.0);
    body.append(&subtitle);
    let entry = gtk::Entry::builder().placeholder_text(strings::ENTER_AN_ITEM_NAME).build();
    entry.set_size_request(NAME_WIDTH, -1);
    entry.add_css_class("explorer-dialog-text");
    entry.update_property(&[gtk::accessible::Property::Label(strings::ENTER_AN_ITEM_NAME)]);
    body.append(&entry);
    let warning = gtk::Popover::builder().autohide(false).has_arrow(true).position(gtk::PositionType::Bottom).build();
    warning.set_child(Some(&gtk::Label::new(Some(strings::INVALID_FILENAME))));
    warning.add_css_class("explorer-teaching-tip");
    warning.set_parent(&entry);
    let title = strings::with_texts(strings::CREATE_NEW_ITEM, &[kind]);
    let typed = entry.downgrade();
    let window = dialog(
        parent,
        &title,
        body.upcast_ref(),
        &[(strings::CREATE, true), (strings::CANCEL, false)],
        move |pressed| {
            if pressed == Some(0)
                && let Some(entry) = typed.upgrade()
            {
                done(entry.text().to_string());
            }
        },
    );
    let create = button_labelled(&window, strings::CREATE);
    let valid = Rc::new(valid);
    let check = {
        let (create, warning, valid) = (create.clone(), warning.downgrade(), Rc::clone(&valid));
        move |entry: &gtk::Entry| {
            let text = entry.text();
            let ok = valid(&text);
            if let Some(create) = &create {
                create.set_sensitive(ok);
            }
            if let Some(warning) = warning.upgrade() {
                if !ok && !text.is_empty() { warning.popup() } else { warning.popdown() }
            }
        }
    };
    check(&entry);
    entry.connect_changed(check);
    entry.connect_activate(move |_| {
        if let Some(create) = create.as_ref().filter(|c| c.is_sensitive()) {
            create.emit_clicked();
        }
    });
    let weak = warning.downgrade();
    entry.connect_destroy(move |_| {
        if let Some(warning) = weak.upgrade() {
            warning.unparent();
        }
    });
    // DisplayControlOnLoaded: the name box has the keyboard, after the default button took it
    let focus = entry.downgrade();
    window.connect_map(move |_| {
        if let Some(entry) = focus.upgrade() {
            entry.grab_focus();
        }
    });
    entry.grab_focus();
}

/// "Archive password": `question` and a box for a password; the callback gets it when OK is pressed.
pub fn password(parent: &gtk::Window, question: &str, done: impl Fn(String) + 'static) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, NAME_ROW_SPACING);
    let subtitle = gtk::Label::new(Some(question));
    wraps(&subtitle);
    subtitle.set_xalign(0.0);
    body.append(&subtitle);
    let entry = gtk::PasswordEntry::builder().placeholder_text(strings::PASSWORD).show_peek_icon(true).build();
    entry.set_size_request(NAME_WIDTH, -1);
    entry.add_css_class("explorer-dialog-text");
    entry.update_property(&[gtk::accessible::Property::Label(strings::PASSWORD)]);
    body.append(&entry);
    let typed = entry.downgrade();
    let window = dialog(
        parent,
        strings::ARCHIVE_PASSWORD_TITLE,
        body.upcast_ref(),
        &[(strings::OK, true), (strings::CANCEL, false)],
        move |pressed| {
            if pressed == Some(0)
                && let Some(entry) = typed.upgrade()
            {
                done(entry.text().to_string());
            }
        },
    );
    let ok = button_labelled(&window, strings::OK);
    if let Some(ok) = &ok {
        ok.set_sensitive(false);
        let ok = ok.clone();
        entry.connect_changed(move |entry| ok.set_sensitive(!entry.text().is_empty()));
    }
    entry.connect_activate(move |_| {
        if let Some(ok) = ok.as_ref().filter(|ok| ok.is_sensitive()) {
            ok.emit_clicked();
        }
    });
    let focus = entry.downgrade();
    window.connect_map(move |_| {
        if let Some(entry) = focus.upgrade() {
            entry.grab_focus();
        }
    });
    entry.grab_focus();
}

/// The button of the dialog `window` labelled `label`.
fn button_labelled(window: &gtk::Window, label: &str) -> Option<gtk::Button> {
    let mut stack: Vec<gtk::Widget> = window.child().into_iter().collect();
    while let Some(widget) = stack.pop() {
        if let Some(button) = widget.downcast_ref::<gtk::Button>().filter(|b| b.label().as_deref() == Some(label)) {
            return Some(button.clone());
        }
        stack.extend(std::iter::successors(widget.first_child(), gtk::Widget::next_sibling));
    }
    None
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
    let window = fill(window, title, body.upcast_ref(), &[(strings::OK, true)], |_| true);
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

/// What was chosen to open a file with.
pub enum Chosen {
    /// This app, and for all files of the type from now on if `always`.
    App {
        /// The app.
        app: gio::AppInfo,
        /// "Always use this app" was checked.
        always: bool,
    },
    /// None of them: the App Store may have one.
    Store,
}

/// Whether `app` can be given a file: one that opens only addresses of its own (`steam:`), or nothing, can't.
fn opens_files(app: &gio::AppInfo) -> bool {
    let types = app.supported_types();
    let own_addresses_only = !types.is_empty() && types.iter().all(|t| t.starts_with("x-scheme-handler/"));
    (app.supports_files() || app.supports_uris()) && !own_addresses_only
}

/// The apps to choose from: the ones for `content_type` first, then all others that open files, by name. Also how many
/// are for the type.
fn apps_for(content_type: &str) -> (Vec<gio::AppInfo>, usize) {
    let mut apps = gio::AppInfo::recommended_for_type(content_type);
    let fitting = apps.len();
    let mut others: Vec<gio::AppInfo> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show() && opens_files(app) && !apps.iter().any(|a| a.equal(app)))
        .collect();
    others.sort_by_cached_key(|app| app.display_name().to_lowercase());
    apps.extend(others);
    (apps, fitting)
}

/// An app in the list of [`choose_app`].
fn app_row(app: &gio::AppInfo) -> gtk::ListBoxRow {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, APP_ICON_GAP);
    let icon = app.icon().unwrap_or_else(|| gio::ThemedIcon::new("application-x-executable").upcast());
    let image = gtk::Image::from_gicon(&icon);
    image.set_pixel_size(ADD_ICON);
    line.append(&image);
    let name = gtk::Label::new(Some(&app.display_name()));
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    line.append(&name);
    let row = gtk::ListBoxRow::builder().child(&line).height_request(APP_ROW_HEIGHT).build();
    row.update_property(&[gtk::accessible::Property::Label(&app.display_name())]);
    row
}

const APP_ROW_HEIGHT: i32 = 40;
const APP_ICON_GAP: i32 = 12;
/// Seven rows.
const APP_LIST_HEIGHT: i32 = 280;

/// Choose an app (OPS-19): every one for `content_type`, then all others, and "Always use this app". A file that none
/// is installed for (`store`) can also go to the App Store, as Windows' picker offers.
///
/// The first app is selected only when it is one for the type; else OK waits until one is chosen, as in Windows.
pub fn choose_app(parent: &gtk::Window, title: &str, content_type: &str, store: bool, done: impl Fn(Chosen) + 'static) {
    let (apps, fitting) = apps_for(content_type);
    let list = gtk::ListBox::new();
    list.add_css_class("explorer-app-list");
    list.set_tab_behavior(gtk::ListTabBehavior::Item); // Tab goes on to the check box; the arrows move in the list
    for app in &apps {
        list.append(&app_row(app));
    }
    let first_row = list.row_at_index(0);
    if fitting > 0 {
        list.select_row(first_row.as_ref());
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("explorer-dialog-body");
    body.append(&gtk::ScrolledWindow::builder().child(&list).min_content_height(APP_LIST_HEIGHT).build());
    let always = gtk::CheckButton::with_label(strings::ALWAYS_USE);
    // a file of an unknown type has nothing that others of its kind can be told by: "always" would mean all of them
    always.set_visible(!gio::content_type_is_unknown(content_type));
    body.append(&always);
    let buttons = [(strings::OPEN_APP_STORE, false), (strings::CANCEL, false), (strings::OK, true)];
    let first = usize::from(!store);
    let chosen = list.clone();
    let window = dialog(parent, title, body.upcast_ref(), &buttons[first..], move |pressed| {
        match pressed.map(|at| at + first) {
            Some(0) => done(Chosen::Store),
            Some(2) => {
                if let Some(row) = chosen.selected_row()
                    && let Some(app) = usize::try_from(row.index()).ok().and_then(|i| apps.get(i))
                {
                    done(Chosen::App { app: app.clone(), always: always.is_active() });
                }
            }
            _ => {}
        }
    });
    let Some(ok) = button_labelled(&window, strings::OK) else { return };
    if fitting == 0 {
        ok.set_sensitive(false);
        if let Some(row) = first_row {
            row.grab_focus();
        }
    }
    let waiting = ok.downgrade();
    list.connect_row_selected(move |_, row| {
        if let Some(ok) = waiting.upgrade() {
            ok.set_sensitive(row.is_some());
        }
    });
    // A double-click on an app, and Enter on the selected one, are OK. Enter and Space on another one select it.
    list.set_activate_on_single_click(false);
    let answer = ok.downgrade();
    list.connect_row_activated(move |_, _| {
        if let Some(ok) = answer.upgrade() {
            ok.emit_clicked();
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let of_list = list.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        let enter = matches!(key, gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter);
        let Some(list) = of_list.upgrade().filter(|_| enter || key == gtk::gdk::Key::space) else {
            return glib::Propagation::Proceed;
        };
        let here = list.focus_child().and_downcast::<gtk::ListBoxRow>();
        if here.as_ref().is_some_and(gtk::ListBoxRow::is_selected) {
            if enter {
                ok.emit_clicked();
            }
        } else {
            list.select_row(here.as_ref());
        }
        glib::Propagation::Stop
    });
    list.add_controller(keys);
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
