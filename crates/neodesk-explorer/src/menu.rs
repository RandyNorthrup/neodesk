// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's menus (Files' `MenuFlyout`s: CTX-01, CTX-02, TB-04, TB-06, NAV-01, NAV-04): a menu model drawn as a
//! popover of named items. GTK's own model menu gives its items no accessible name (GTK 4.24 exposes them as nameless
//! "menu item"s), so a screen reader could not say them (AC-FILES-1-10); here each item is a button with the menu-item
//! role and its label as its name, running the same window action. Sections are divided by separators, submenus open
//! beside their item (as `WinUI`'s `CascadingMenuHelper` places them), and an item's keys are shown at its end, as
//! Windows shows them. Each command has Files' icon (`ContentPageContextFlyoutFactory.cs` and the actions' `Glyph`),
//! each app its own; in a menu with icons the items without one keep their place
//! (`MenuFlyoutItemPlaceholderThemeThickness`).

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::icons;
use crate::menu_popover::MenuPopover;
use neodesk_explorer_core::motion;

/// How a menu opens (THEME-08), as its `MenuFlyout` in Files has `AreOpenCloseAnimationsEnabled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// `WinUI`'s `MenuPopupThemeTransition` (the default): it comes down (or up) from half its height away.
    Unrolled,
    /// At once: `AreOpenCloseAnimationsEnabled="False"` (`FastContextFlyout`'s menus of items, cards and the sidebar;
    /// the Back and Forward history).
    AtOnce,
    /// The command bar's "See more" (`CommandBarOverflowPresenter`): out of the bar's edge, its whole height.
    Overflow,
}

/// The keys of a window action, for showing at a menu item's end ("Ctrl+C"), or None.
pub type Keys = fn(&str, Option<&glib::Variant>) -> Option<String>;

/// The icon a command has in Files, as a theme name: `ThemedIcon`s in their layers, and Segoe glyphs as Fluent's.
fn icon_of(action: &str) -> Option<String> {
    let key = match action.strip_prefix("win.")?.split("::").next()? {
        "cut" => "Cut",
        "copy" | "entry-copy" | "write-image" | "entry-create-image" | "entry-clone-drive" => "Copy",
        "paste" | "paste-to-selection" => "Paste",
        "copy-path" => "CopyAsPath",
        "rename" => "Rename",
        "delete" | "empty-bin" => "Delete",
        "restore" | "restore-all" => "RestoreDeleted",
        "properties" | "entry-properties" | "entry-drive-properties" => "Properties",
        "open" => "OpenFile",
        "quick-look" | "mount-image" => "Open",
        "choose-app" => "OpenWith",
        "open-new-tab" | "entry-new-tab" => "OpenInTab",
        "open-new-window" | "entry-new-window" => "OpenInWindow",
        "open-in-split" => "OpenInPaneVertical",
        "toggle-split" => "Panes.Vertical",
        "extract-archive" | "inspect-archive" | "compress-zip" | "compress-tar-zst" => "Actions.Extracting",
        "pin" | "entry-pin" => "FavoritePin",
        "unpin" | "entry-unpin" => "FavoritePinRemove",
        "add-favorite" => "FavoriteAdd",
        "remove-favorite" | "entry-unfavorite" => "Favorite",
        "entry-eject" => "Actions.Eject",
        "select-all" => "SelectAll",
        "clear-selection" => "SelectNone",
        "invert-selection" => "SelectInvert",
        "layout" if action.ends_with("details") => "IconLayout.Details",
        "layout" => "IconLayout.Grid",
        // the commands whose icon in Files is a Segoe glyph
        "refresh" => return Some(icons::name("glyph.refresh")),
        // the navigation buttons' "See more" (NavigationToolbar.xaml 159-172): each item has its command's BaseGlyph, the
        // glyph of its button
        "forward" => return Some(icons::name("NavForward")),
        "up" => return Some(icons::name("NavUp")),
        "new-folder" => return Some(icons::name("glyph.folder")),
        "new-file" => return Some(icons::name("glyph.file")),
        "open-location" | "entry-location" => return Some(icons::name("glyph.openlocation")),
        "open-terminal" | "entry-terminal" => return Some(icons::name("glyph.terminal")),
        _ => return None,
    };
    Some(icons::layered(key))
}

/// The attribute of a submenu's item that names its icon.
pub const ICON: &str = "neodesk-icon";
/// An [`ICON`] that says the item has none, though its command has one elsewhere (Files gives the same command an icon
/// in one menu and not in another: Home's Eject has none).
pub const NO_ICON: &str = "";
/// The attribute of an item that shows whether it is chosen: [`RADIO`] (`RadioMenuFlyoutItem`, a bullet) or [`TOGGLE`]
/// (`ToggleMenuFlyoutItem`, a check mark). Its action's state says whether it is.
pub const CHECK: &str = "neodesk-check";
/// One of a group, its bullet shown when it is the one chosen.
pub const RADIO: &str = "radio";
/// On or off, its check mark shown when it is on.
pub const TOGGLE: &str = "toggle";

/// The icon of the item at `index`.
fn icon_at(model: &gio::MenuModel, index: i32) -> Option<gio::Icon> {
    if let Some(icon) = attribute(model, index, "icon").and_then(|v| gio::Icon::deserialize(&v)) {
        return Some(icon);
    }
    let text = |name: &str| attribute(model, index, name).and_then(|v| v.str().map(str::to_owned));
    let name = match text(ICON) {
        Some(name) => Some(name).filter(|name| name != NO_ICON),
        None => text("action").and_then(|action| {
            let target = attribute(model, index, "target").and_then(|v| v.str().map(str::to_owned));
            icon_of(&target.map_or_else(|| action.clone(), |target| format!("{action}::{target}")))
        }),
    };
    name.map(|name| gio::ThemedIcon::new(&name).upcast())
}

/// Whether an item of `model` (not of its submenus) has an icon.
fn has_icons(model: &gio::MenuModel) -> bool {
    (0..model.n_items()).any(|index| {
        model.item_link(index, "section").map_or_else(|| icon_at(model, index).is_some(), |section| has_icons(&section))
    })
}

/// An item's icon, or its place.
fn picture(icon: Option<&gio::Icon>) -> gtk::Image {
    let picture = icon.map_or_else(gtk::Image::new, gtk::Image::from_gicon);
    picture.set_pixel_size(ICON_SIZE);
    picture.add_css_class("explorer-menu-icon");
    picture
}

const ICON_SIZE: i32 = 16;

fn attribute(model: &gio::MenuModel, index: i32, name: &str) -> Option<glib::Variant> {
    model.item_attribute_value(index, name, None)
}

/// What an item shows at its start: whether it is chosen (`CheckGlyph`), or the place of that (`WinUI`'s
/// `CheckPlaceholder` state, in a menu with such items), or nothing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Radio,
    Toggle,
    Placeholder,
    None,
}

/// The check glyph of an item (`WinUI`: `FontIcon` 12 px, 16 before the text, `MenuFlyoutSubItemChevron`'s colour,
/// shown when the item is chosen). A radio's bullet (E915) is drawn by the style; a toggle's is Fluent's check mark.
fn check_glyph(check: Check) -> gtk::Image {
    let glyph = if check == Check::Toggle {
        gtk::Image::from_icon_name(&icons::name("glyph.checkmark"))
    } else {
        gtk::Image::new()
    };
    glyph.set_pixel_size(CHECK_SIZE);
    glyph.add_css_class("explorer-menu-check");
    if check == Check::Radio {
        glyph.add_css_class("explorer-menu-radio");
    }
    glyph.set_accessible_role(gtk::AccessibleRole::Presentation);
    glyph
}

const CHECK_SIZE: i32 = 12;

/// Whether an item of `model` (not of its submenus) shows whether it is chosen.
fn has_checks(model: &gio::MenuModel) -> bool {
    (0..model.n_items()).any(|index| {
        model
            .item_link(index, "section")
            .map_or_else(|| attribute(model, index, CHECK).is_some(), |section| has_checks(&section))
    })
}

fn item(
    label: &str,
    action: Option<&str>,
    target: Option<&glib::Variant>,
    keys: Option<String>,
    check: Check,
) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    if check != Check::None {
        content.append(&check_glyph(check));
    }
    let text = gtk::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    content.append(&text);
    if let Some(keys) = keys {
        let shown = gtk::Label::new(Some(&keys));
        shown.add_css_class("explorer-menu-keys");
        content.append(&shown);
    }
    let button: gtk::Button = match check {
        Check::Radio | Check::Toggle => {
            let role = if check == Check::Radio {
                gtk::AccessibleRole::MenuItemRadio
            } else {
                gtk::AccessibleRole::MenuItemCheckbox
            };
            // a toggle button follows its action's state: chosen when the state is its target (or true)
            let toggle = gtk::ToggleButton::builder().child(&content).accessible_role(role).build();
            toggle.connect_active_notify(|toggle| {
                let checked =
                    if toggle.is_active() { gtk::AccessibleTristate::True } else { gtk::AccessibleTristate::False };
                toggle.update_state(&[gtk::accessible::State::Checked(checked)]);
            });
            toggle.upcast()
        }
        Check::Placeholder | Check::None => {
            gtk::Button::builder().child(&content).accessible_role(gtk::AccessibleRole::MenuItem).build()
        }
    };
    button.add_css_class("explorer-menu-item");
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    if let Some(action) = action {
        button.set_action_name(Some(action));
        button.set_action_target_value(target);
    }
    button
}

fn fill(
    list: &gtk::Box,
    model: &gio::MenuModel,
    keys: Keys,
    root: &glib::WeakRef<gtk::Popover>,
    (pictures, checks): (bool, bool),
) {
    let with_icon = |button: &gtk::Button, index: i32| {
        if let Some(content) = button.child().and_downcast::<gtk::Box>().filter(|_| pictures) {
            // after the check glyph, when there is one (WinUI: the check's column, then the icon's)
            let glyph = content.first_child().filter(|c| c.has_css_class("explorer-menu-check"));
            content.insert_child_after(&picture(icon_at(model, index).as_ref()), glyph.as_ref());
        }
    };
    let check_of = |index: i32| match attribute(model, index, CHECK).and_then(|v| v.str().map(str::to_owned)) {
        Some(kind) if kind == RADIO => Check::Radio,
        Some(_) => Check::Toggle,
        None if checks => Check::Placeholder,
        None => Check::None,
    };
    for index in 0..model.n_items() {
        if let Some(section) = model.item_link(index, "section") {
            let hint = attribute(model, index, "display-hint").and_then(|v| v.str().map(str::to_owned));
            if hint.as_deref() == Some(HORIZONTAL) {
                if section.n_items() > 0 {
                    if list.first_child().is_some() {
                        let line = gtk::Separator::new(gtk::Orientation::Horizontal);
                        line.add_css_class("explorer-menu-separator");
                        list.append(&line);
                    }
                    list.append(&primary_row(&section, root));
                }
                continue;
            }
            if list.first_child().is_some() {
                let line = gtk::Separator::new(gtk::Orientation::Horizontal);
                line.add_css_class("explorer-menu-separator");
                list.append(&line);
            }
            fill(list, &section, keys, root, (pictures, checks));
            continue;
        }
        let label = attribute(model, index, "label").and_then(|v| v.str().map(str::to_owned)).unwrap_or_default();
        if let Some(submenu) = model.item_link(index, "submenu") {
            let opener = item(&label, None, None, None, check_of(index));
            with_icon(&opener, index);
            if let Some(content) = opener.child().and_downcast::<gtk::Box>() {
                content.append(&gtk::Image::from_icon_name(&icons::name("glyph.chevron")));
            }
            opener.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
            // a submenu always comes down from two thirds of its height (MenuFlyoutSubItem), whatever its menu does
            let inner = built(&submenu, keys, Some(motion::SUBMENU));
            inner.set_parent(&opener);
            let child = inner.downgrade();
            opener.connect_destroy(move |_| {
                if let Some(inner) = child.upgrade() {
                    inner.unparent(); // a popover is not a child GTK takes down with its parent
                }
            });
            // beside its item, where WinUI's CascadingMenuHelper puts it (menu_popover)
            if let Some(beside) = inner.downcast_ref::<MenuPopover>() {
                beside.set_beside();
            }
            inner.add_css_class(SUBMENU);
            let shown = inner.downgrade();
            opener.connect_clicked(move |_| {
                if let Some(inner) = shown.upgrade().and_downcast::<MenuPopover>() {
                    inner.open_beside();
                }
            });
            // choosing in the submenu closes the whole menu (its items say so themselves: see below); closing it
            // alone (Left, Escape) gives the keyboard back to its item
            let back = opener.downgrade();
            inner.connect_closed(move |_| {
                let back = back.clone();
                glib::idle_add_local_once(move || {
                    // after GTK has moved the keyboard off the closed popover, if the menu itself is still open
                    if let Some(opener) = back.upgrade().filter(WidgetExt::is_mapped) {
                        opener.grab_focus();
                    }
                });
            });
            let shown = inner.downgrade();
            inner.connect_map(move |_| {
                let first = shown.upgrade().and_then(|m| m.child()).and_downcast::<gtk::Box>();
                if let Some(first) = first.as_ref().map(choices).and_then(|items| items.into_iter().next()) {
                    focus(&first);
                }
            });
            closes(&inner, root);
            list.append(&opener);
            continue;
        }
        let action = attribute(model, index, "action").and_then(|v| v.str().map(str::to_owned));
        let target = attribute(model, index, "target");
        let shown_keys = action.as_deref().and_then(|a| keys(a, target.as_ref()));
        let button = item(&label, action.as_deref(), target.as_ref(), shown_keys, check_of(index));
        with_icon(&button, index);
        let close = root.clone();
        button.connect_clicked(move |_| {
            if let Some(menu) = close.upgrade() {
                menu.popdown();
            }
        });
        list.append(&button);
    }
}

/// The items of a menu's `list` that can be chosen, in order (the primary row is one, when a button of it can be).
fn choices(list: &gtk::Box) -> Vec<gtk::Widget> {
    std::iter::successors(list.first_child(), gtk::Widget::next_sibling)
        .filter(|w| {
            w.is_visible()
                && if w.has_css_class(PRIMARY) {
                    row_buttons(w).next().is_some()
                } else {
                    w.is::<gtk::Button>() && w.is_sensitive()
                }
        })
        .collect()
}

/// The buttons of the primary row `row` that can be chosen.
fn row_buttons(row: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> {
    std::iter::successors(row.first_child(), gtk::Widget::next_sibling).filter(|b| b.is_sensitive() && b.is_visible())
}

/// Give the keyboard to the item `item`: the primary row's first button that can be chosen
/// (`FastContextFlyout`: the row's host forwards its focus).
fn focus(item: &gtk::Widget) {
    if item.has_css_class(PRIMARY) {
        if let Some(first) = row_buttons(item).next() {
            first.grab_focus();
        }
    } else {
        item.grab_focus();
    }
}

/// Whether the item `item` has the keyboard (a button of it, for the primary row).
fn has_keyboard(item: &gtk::Widget) -> bool {
    item.has_focus() || (item.has_css_class(PRIMARY) && item.focus_child().is_some())
}

/// The class of the primary row (`IsPrimary`).
const PRIMARY: &str = "explorer-menu-primary";
/// GTK's own hint for a section drawn as a row of buttons; here, Files' primary commands.
pub const HORIZONTAL: &str = "horizontal-buttons";
/// `PrimaryCommandButtonStyle`: 38 by 38; the row's `Spacing="2"`.
const PRIMARY_BUTTON: i32 = 38;
const PRIMARY_SPACING: i32 = 2;

/// Files' primary commands (`FastContextFlyout.BuildPrimaryCommandRow`): a row of icon buttons, each named and with
/// its name as its tooltip; choosing one closes the menu.
fn primary_row(model: &gio::MenuModel, root: &glib::WeakRef<gtk::Popover>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, PRIMARY_SPACING);
    row.add_css_class(PRIMARY);
    for index in 0..model.n_items() {
        let label = attribute(model, index, "label").and_then(|v| v.str().map(str::to_owned)).unwrap_or_default();
        let image = icon_at(model, index).map_or_else(gtk::Image::new, |icon| gtk::Image::from_gicon(&icon));
        image.set_pixel_size(ICON_SIZE);
        let button = gtk::Button::builder().child(&image).tooltip_text(&label).build();
        button.set_size_request(PRIMARY_BUTTON, PRIMARY_BUTTON);
        button.add_css_class("explorer-menu-primary-button");
        button.update_property(&[gtk::accessible::Property::Label(&label)]);
        if let Some(action) = attribute(model, index, "action").and_then(|v| v.str().map(str::to_owned)) {
            button.set_action_name(Some(&action));
            button.set_action_target_value(attribute(model, index, "target").as_ref());
        }
        let close = root.clone();
        button.connect_clicked(move |_| {
            if let Some(menu) = close.upgrade() {
                menu.popdown();
            }
        });
        row.append(&button);
    }
    row
}

/// Choosing anything in `inner` closes the whole menu `root`. Every item is wired, not only those that can be chosen
/// now: an item whose action is not found yet (the menu is not in a window while it is made) cannot be chosen yet.
fn closes(inner: &gtk::Popover, root: &glib::WeakRef<gtk::Popover>) {
    let Some(list) = inner.child().and_downcast::<gtk::Box>() else { return };
    for item in std::iter::successors(list.first_child(), gtk::Widget::next_sibling) {
        let root = root.clone();
        if let Some(button) = item.downcast_ref::<gtk::Button>().filter(|_| !opens_submenu(&item)) {
            button.connect_clicked(move |_| {
                if let Some(root) = root.upgrade() {
                    root.popdown();
                }
            });
        }
    }
}

/// A menu's keys, as Windows': Up and Down go round its items, Home and End to the first and last, Right opens a
/// submenu and Left closes it (Enter and Space choose, as any button; Escape closes, as any popover).
fn arrow_keys(list: &gtk::Box) {
    let controller = gtk::EventControllerKey::new();
    let weak = list.downgrade();
    controller.connect_key_pressed(move |_, key, _, _| {
        let Some(list) = weak.upgrade() else { return glib::Propagation::Proceed };
        let items = choices(&list);
        let Some(end) = items.len().checked_sub(1) else { return glib::Propagation::Proceed };
        let here = items.iter().position(has_keyboard);
        // in the primary row Left and Right go along its buttons (`XYFocusKeyboardNavigation`)
        if let Some(row) = here.map(|at| &items[at]).filter(|item| item.has_css_class(PRIMARY)) {
            let buttons: Vec<gtk::Widget> = row_buttons(row).collect();
            let at = buttons.iter().position(WidgetExt::has_focus);
            let next = match key {
                gdk::Key::Right | gdk::Key::KP_Right => at.map(|at| at + 1).filter(|n| *n < buttons.len()),
                gdk::Key::Left | gdk::Key::KP_Left => at.and_then(|at| at.checked_sub(1)),
                _ => None,
            };
            if matches!(key, gdk::Key::Right | gdk::Key::KP_Right | gdk::Key::Left | gdk::Key::KP_Left) {
                if let Some(next) = next {
                    buttons[next].grab_focus();
                }
                return glib::Propagation::Stop;
            }
        }
        let to = match key {
            gdk::Key::Down | gdk::Key::KP_Down => here.map_or(0, |at| if at == end { 0 } else { at + 1 }),
            gdk::Key::Up | gdk::Key::KP_Up => here.map_or(end, |at| at.checked_sub(1).unwrap_or(end)),
            gdk::Key::Home | gdk::Key::KP_Home => 0,
            gdk::Key::End | gdk::Key::KP_End => end,
            gdk::Key::Right | gdk::Key::KP_Right => {
                if let Some(item) = here.map(|at| &items[at]).filter(|item| opens_submenu(item)) {
                    item.activate();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            gdk::Key::Left | gdk::Key::KP_Left => {
                let menu = list.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>();
                let inner = menu.filter(|menu| menu.has_css_class(SUBMENU));
                if let Some(inner) = inner {
                    inner.popdown();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            _ => return glib::Propagation::Proceed,
        };
        focus(&items[to]);
        glib::Propagation::Stop
    });
    list.add_controller(controller);
}

/// Whether the item `widget` opens a submenu.
fn opens_submenu(widget: &gtk::Widget) -> bool {
    std::iter::successors(widget.first_child(), gtk::Widget::next_sibling).any(|child| child.is::<gtk::Popover>())
}

/// The class of a submenu's popover.
const SUBMENU: &str = "explorer-submenu";

/// `model` as a popover of named items, opening as `opening` says.
#[must_use]
pub fn popover(model: &impl IsA<gio::MenuModel>, keys: Keys, opening: Opening) -> gtk::Popover {
    let motion = match opening {
        Opening::Unrolled => Some(motion::MENU),
        Opening::AtOnce => None,
        Opening::Overflow => Some(motion::OVERFLOW),
    };
    built(model, keys, motion)
}

/// `model` as a popover of named items, opening as `motion` says (None: at once).
fn built(model: &impl IsA<gio::MenuModel>, keys: Keys, motion: Option<motion::Opening>) -> gtk::Popover {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list.add_css_class("explorer-menu");
    list.set_accessible_role(gtk::AccessibleRole::Menu);
    let menu: gtk::Popover = MenuPopover::new(motion).upcast();
    menu.set_child(Some(&list));
    menu.set_has_arrow(false);
    menu.add_css_class("explorer-menu-popover");
    let model = model.upcast_ref();
    fill(&list, model, keys, &menu.downgrade(), (has_icons(model), has_checks(model)));
    arrow_keys(&list);
    menu
}

/// Take every row out of `list`, and nothing else. A menu shown from a point of a list hangs from the list itself, so
/// its popover is a child that is not a row; `gtk_list_box_remove` refuses such a child with a warning, and
/// `gtk_list_box_remove_all` (GTK 4.24 `gtklistbox.c`) removes the first child until there is none, which then never
/// ends: the window hung when a menu's own action (Unpin) remade the sidebar.
pub fn clear_rows(list: &gtk::ListBox) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
}

/// Show `model` from `widget` (at a point of it, or below it), opening as `opening` says; the menu goes when it
/// closes.
pub fn popup(
    model: &impl IsA<gio::MenuModel>,
    keys: Keys,
    widget: &gtk::Widget,
    at: Option<(f64, f64)>,
    opening: Opening,
) {
    let menu = popover(model, keys, opening);
    menu.set_parent(widget);
    if let Some((x, y)) = at {
        #[allow(clippy::cast_possible_truncation)] // widget coordinates
        menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        menu.set_halign(gtk::Align::Start);
    }
    // what had the keyboard has it again: GTK gives it to what the menu hangs from
    let before = widget.root().and_then(|root| root.focus()).map(|focus| focus.downgrade());
    let from = widget.downgrade();
    menu.connect_closed(move |menu| {
        let (menu, before, from) = (menu.downgrade(), before.clone(), from.clone());
        // gtk_popover_popdown gives the keyboard to `from` just after `closed` (gtkpopover.c, cascade_popdown): it goes
        // back the moment it gets there, in the same call, so a key typed right after the menu closes (a name to jump
        // to) reaches what had it and never `from` (where it was lost or changed what was selected)
        let window = from.upgrade().and_then(|from| from.root()).and_downcast::<gtk::Window>();
        let waiting: Rc<Cell<Option<glib::SignalHandlerId>>> = Rc::default();
        if let Some(window) = &window {
            let (before, from, handler) = (before.clone(), from.clone(), Rc::clone(&waiting));
            waiting.set(Some(window.connect_focus_widget_notify(move |window| {
                let Some(from) = from.upgrade() else { return };
                if GtkWindowExt::focus(window).as_ref() != Some(&from) {
                    return; // on its way there
                }
                if let Some(id) = handler.take() {
                    window.disconnect(id);
                }
                if let Some(before) = before.as_ref().and_then(glib::WeakRef::upgrade).filter(WidgetExt::is_mapped) {
                    before.grab_focus();
                }
            })));
        }
        glib::idle_add_local_once(move || {
            // after its action has run
            if let Some(menu) = menu.upgrade().filter(|menu| menu.parent().is_some()) {
                menu.unparent();
            }
            let Some(id) = waiting.take() else { return }; // given back already
            if let Some(window) = &window {
                window.disconnect(id);
            }
            // GTK did not move it (`from` had it when the menu closed): as above, unless the menu's action gave it to
            // something else (a name being typed)
            let before = before.and_then(|before| before.upgrade()).filter(WidgetExt::is_mapped);
            let (Some(before), Some(from)) = (before, from.upgrade()) else { return };
            let now = from.root().and_then(|root| root.focus());
            if now.is_none_or(|now| now == from || before.is_ancestor(&now)) {
                before.grab_focus();
            }
        });
    });
    // what it was shown from may go first (a sidebar item that its action unpins): GTK does not take it down with it
    let shown = menu.downgrade();
    widget.connect_destroy(move |widget| {
        if let Some(menu) = shown.upgrade().filter(|menu| menu.parent().as_ref() == Some(widget)) {
            menu.unparent();
        }
    });
    menu.popup();
    if let Some(first) =
        menu.child().and_downcast::<gtk::Box>().as_ref().map(choices).and_then(|i| i.into_iter().next())
    {
        focus(&first);
    }
}
