// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Layouts/DetailsLayoutPage.xaml.cs (MIT)

//! The Details and Grid layouts (VIEW-01, VIEW-02, VIEW-05, COL-01, COL-03, COL-04, COL-05): how a row or a tile
//! shows an item. Files' `DetailsLayoutPage.xaml` and `GridLayoutPage.xaml` are the structure: Details is a column
//! view with Name (icon and name), Date modified, Type and Size, plus Original path and Date deleted in the Recycle Bin
//! and Path in search results, each shown or hidden, as wide and in the order its folder keeps (COL-03); Grid is tiles
//! with a large icon (or the cached thumbnail) over the name.
//!
//! Files' Icon column is pinned at the row's start; here the icon is part of the Name cell, so it moves with Name
//! when Name is dragged elsewhere.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::columns::{self, ColumnId, ColumnLayout, Location};
use neodesk_explorer_core::dates::Moment;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::size;
use neodesk_explorer_core::thumbnailing::{Request, Shown, Thumbnailing};
use neodesk_explorer_core::thumbnails::{self, Bucket, Cached};

use crate::clock::{self, Clock};
use crate::model::item_of;
use crate::strings;

/// Files' dimmed opacity for hidden items (`Constants.UI.DimItemOpacity`, VIEW-14).
pub const DIM_OPACITY: f64 = 0.4;
/// Files' Details sizes (`DetailsViewSizeKind`, VIEW-02), smallest first: the icon (`LayoutSizeKindHelper.GetIconSize`)
/// and the row's height (`GetDetailsViewRowHeight`).
pub const DETAILS_SIZES: [(i32, i32); 5] = [(16, 28), (16, 36), (20, 40), (24, 44), (32, 48)];
/// Files' default Details size (`LayoutSettingsService.DetailsViewSize`: Small).
pub const DETAILS_DEFAULT: usize = 1;
/// Files' twelve Grid sizes (`GridViewSizeKind`, VIEW-05), smallest first: a tile's width (`GetGridViewItemWidth`); its
/// picture is as high.
pub const GRID_WIDTHS: [i32; 12] = [80, 100, 120, 140, 160, 180, 200, 220, 240, 260, 280, 300];
/// Files' default Grid size (`GridViewSizeKind.Large`).
pub const GRID_DEFAULT: usize = 7;
/// `GetIconSize` for the Grid: 96 at Small, 128 up to Large, 256 above.
const GRID_ICONS: [(usize, i32); 2] = [(0, 96), (7, 128)];
const GRID_ICON_LARGEST: i32 = 256;
/// The picture's margin in a tile (`GridLayoutPage.xaml`'s `PictureBorder` Margin 12, at each side).
const GRID_PICTURE_MARGINS: i32 = 24;
const GRID_LABEL_LINES: i32 = 2;

/// The Grid's tile width at size `size` (an index of [`GRID_WIDTHS`]).
#[must_use]
pub fn grid_width(size: usize) -> i32 {
    GRID_WIDTHS[size.min(GRID_WIDTHS.len() - 1)]
}

/// The icon a Grid tile of size `size` shows: Files' icon size, made smaller where the picture's place is (its `Image`
/// is `Stretch="Uniform"` within the tile less its margins).
#[must_use]
pub fn grid_icon(size: usize) -> i32 {
    let wanted = GRID_ICONS.iter().find(|(upto, _)| size <= *upto).map_or(GRID_ICON_LARGEST, |(_, icon)| *icon);
    wanted.min(grid_width(size) - GRID_PICTURE_MARGINS)
}

/// The icon a Details row of size `size` (an index of [`DETAILS_SIZES`]) shows.
#[must_use]
pub fn details_icon(size: usize) -> i32 {
    DETAILS_SIZES[size.min(DETAILS_SIZES.len() - 1)].0
}

/// The least height a Details row of size `size` has (its cells' height; the row's style may add to it).
#[must_use]
pub fn details_row(size: usize) -> i32 {
    DETAILS_SIZES[size.min(DETAILS_SIZES.len() - 1)].1
}

/// The width the Grid is taken to have before it is sized.
const GRID_WIDTH_UNSIZED: i32 = 1024;

/// A Details column: its title and the text it shows.
#[derive(Clone, Copy)]
pub struct Column {
    /// The header.
    pub title: &'static str,
    /// The text of a cell.
    pub text: fn(&Item, Moment) -> String,
    /// The moment a cell's text is of (Unix seconds), for a column of dates.
    pub when: Option<fn(&Item) -> Option<i64>>,
}

/// Wrap `label`, at any character if it must (a name or a path may be one long word), and never show a character it
/// does not have: Pango would end the line with a hyphen.
pub fn wraps(label: &gtk::Label) {
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    let attributes = gtk::pango::AttrList::new();
    attributes.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    label.set_attributes(Some(&attributes));
}

fn date(value: Option<i64>, now: Moment) -> String {
    value.map_or_default(|v| crate::display::date(now, Moment::local(v)))
}

/// Files' Size column: empty for folders.
#[must_use]
pub fn size_text(item: &Item) -> String {
    if item.is_dir {
        String::new()
    } else {
        size::size_string(i64::try_from(item.size).unwrap_or(i64::MAX), crate::display::size_unit())
    }
}

/// The column `id` (`DetailsLayoutColumnDefinitions.BuiltIn`'s header and text).
#[must_use]
pub fn column(id: ColumnId) -> Column {
    match id {
        ColumnId::Name => Column { title: strings::NAME, text: |i, _| crate::display::name(i), when: None },
        ColumnId::Path => Column { title: strings::PATH, text: |i, _| i.location.clone(), when: None },
        ColumnId::OriginalPath => Column {
            title: strings::ORIGINAL_PATH,
            text: |i, _| i.trash.as_ref().map_or_default(|t| parent_of(&t.original_path)),
            when: None,
        },
        ColumnId::DateDeleted => Column {
            title: strings::DATE_DELETED,
            text: |i, now| date(i.trash.as_ref().and_then(|t| t.deleted), now),
            when: Some(|i| i.trash.as_ref().and_then(|t| t.deleted)),
        },
        ColumnId::DateModified => {
            Column { title: strings::DATE_MODIFIED, text: |i, now| date(i.modified, now), when: Some(|i| i.modified) }
        }
        ColumnId::Type => Column { title: strings::TYPE, text: |i, _| i.type_name.clone(), when: None },
        ColumnId::Size => Column { title: strings::SIZE, text: |i, _| size_text(i), when: None },
    }
}

fn parent_of(path: &str) -> String {
    Path::new(path).parent().map_or_default(|p| p.display().to_string())
}

/// The theme icon of `item`: a `.desktop` launcher's explicit file icon when set, a user's own folder's (Documents,
/// Downloads …) for one, as in Windows, else its type's; the theme's largest drawing of it, as Windows scales its
/// large icons to every size.
#[must_use]
pub fn icon_for(item: &Item) -> gio::Icon {
    if let Some(path) = item.icon_path.as_deref().filter(|p| p.is_file()) {
        return gio::FileIcon::new(&gio::File::for_path(path)).upcast();
    }
    // the user's own folders have their own icons in the list too, as Windows' shell gives Files them
    let special = item.is_dir.then(|| crate::icons::special_folder_icon(item.target_uri.as_ref().unwrap_or(&item.uri)));
    let mut names: Vec<&str> = special.flatten().into_iter().collect();
    if !item.is_dir
        && let Some(rom_icon) = neodesk_compat_core::rom::icon_name_for_filename(&item.name)
    {
        names.push(rom_icon);
        names.push("input-gaming");
    }
    names.extend(item.icon_names.iter().map(String::as_str));
    names.push(if item.is_dir {
        "folder"
    } else if item.is_desktop_shortcut {
        "application-x-executable"
    } else {
        "text-x-generic"
    });
    crate::icons::largest(&gio::ThemedIcon::from_names(&names).upcast())
}

/// Show `icon` in an item's `image`: a file or folder drawing as its pixels at the image's size and scale, drawn once
/// ([`crate::icons::drawn`]); anything else as the icon itself. An image not on screen yet takes the first monitor's
/// scale; it is drawn again if its window's is another ([`follow_scale`]).
fn show_icon(image: &gtk::Image, icon: &gio::Icon) {
    let pixels = crate::icons::drawn(icon, image.pixel_size(), image.scale_factor());
    match pixels {
        Some(pixels) => image.set_paintable(Some(&pixels)),
        None => image.set_from_gicon(icon),
    }
}

/// Draw an item's `image` again when its scale changes (it came into a window on a monitor of another scale, or its
/// window moved to one).
fn follow_scale(image: &gtk::Image) {
    let again = |image: &gtk::Image| {
        let drawing = image.paintable().and_then(|pixels| crate::icons::drawing_of(&pixels));
        let icon =
            drawing.map(|path| gio::FileIcon::new(&gio::File::for_path(path)).upcast()).or_else(|| image.gicon());
        if let Some(icon) = icon {
            show_icon(image, &icon);
        }
    };
    image.connect_scale_factor_notify(again);
}

/// A primary click on a row or tile, let go (Files' `FileList_ItemTapped`).
#[derive(Debug, Clone, Copy)]
pub struct Tap {
    /// On the item's name (Files' `ItemName` text): a second, slow click there renames it (VIEW-18).
    pub on_name: bool,
    /// With a finger (`PointerDeviceType.Touch`), not a mouse or pen (VIEW-19).
    pub touch: bool,
    /// With Ctrl or Shift held: the click only selects.
    pub modified: bool,
}

/// What a bound row needs from its owner.
pub trait RowHost: 'static {
    /// Keeps the dates shown true.
    fn clock(&self) -> Rc<Clock>;
    /// The URI being renamed in place, if any.
    fn renaming(&self) -> Option<String>;
    /// The new name typed for `item` (None: renaming was cancelled). `by_key`: Enter or Escape ended it, so the items
    /// have the keyboard again; otherwise the user has moved it somewhere else.
    fn rename_done(&self, item: &Rc<Item>, name: Option<String>, by_key: bool);
    /// The keyboard is leaving the rename box of `item`, which says `name`. GTK is still moving it, up from the box
    /// through its row: nothing may make that row again until it is done.
    fn rename_left(&self, item: &Rc<Item>, name: String);
    /// A secondary click (or Menu key) on the row at `position`; `x`, `y` in `widget`'s coordinates.
    fn row_menu(&self, position: u32, widget: &gtk::Widget, x: f64, y: f64);
    /// A middle click on the row at `position`.
    fn row_middle(&self, position: u32);
    /// A primary click on the row at `position` was let go.
    fn row_tapped(&self, position: u32, tap: Tap);
    /// The second press of a double click on the row at `position` (`touch`: with a finger). True when the item was
    /// opened by the first click already (VIEW-19), so the double click must not open it again.
    fn row_double_pressed(&self, position: u32, touch: bool) -> bool;
    /// A row's Name cell or a tile, `widget`, was made for `list_item` (the selection rectangle finds the items by
    /// them, VIEW-17).
    fn made(&self, widget: &gtk::Widget, list_item: &gtk::ListItem);
    /// The files a drag that starts on the row at `position` takes (OPS-16, `FileList_DragItemsStarting`).
    fn drag_files(&self, position: u32) -> Vec<gio::File>;
    /// Whether `item` takes items dropped on it (a folder, or a program for items dragged from File Explorer).
    fn takes_drops(&self, item: &Item, drop: &gtk::gdk::Drop) -> bool;
    /// Dragged items are held over `item` (`Item_DragOver`): the action to show.
    fn drop_motion(&self, item: &Rc<Item>, target: &gtk::DropTarget) -> gtk::gdk::DragAction;
    /// They left it.
    fn drop_leave(&self, target: &gtk::DropTarget);
    /// They were dropped on it (`Item_Drop`): whether it took them.
    fn drop_on(&self, item: &Rc<Item>, target: &gtk::DropTarget, value: &glib::Value) -> bool;
}

/// The class of the row or tile dragged items are held over (its pointer-over look, as `WinUI`'s list item shows it).
const DROP_HOVER: &str = "explorer-drop-hover";

/// Let the row or tile cell `widget` be dragged, and take drops when its item is a folder (OPS-16).
fn item_dnd<H: RowHost>(widget: &gtk::Widget, list_item: &gtk::ListItem, host: &std::rc::Weak<H>) {
    let (weak_item, weak_host, shown) = (list_item.downgrade(), host.clone(), widget.downgrade());
    let files = move |_, _| {
        let (item, host, shown) = (weak_item.upgrade()?, weak_host.upgrade()?, shown.upgrade()?);
        Some((host.drag_files(item.position()), crate::dnd::whole_item(&shown)))
    };
    crate::dnd::drag_source(widget, files, || {});
    let target = crate::dnd::file_target();
    let (weak_item, weak_host) = (list_item.downgrade(), host.clone());
    target.connect_accept(move |_, drop| {
        match (weak_item.upgrade().as_ref().and_then(bound_item), weak_host.upgrade()) {
            (Some(item), Some(host)) => host.takes_drops(&item, drop),
            _ => false,
        }
    });
    let (weak_item, weak_host, shown) = (list_item.downgrade(), host.clone(), widget.downgrade());
    target.connect_motion(move |target, _, _| {
        let (Some(item), Some(host)) = (weak_item.upgrade().as_ref().and_then(bound_item), weak_host.upgrade()) else {
            return gtk::gdk::DragAction::empty();
        };
        let action = host.drop_motion(&item, target);
        if let Some(widget) = shown.upgrade() {
            let whole = crate::dnd::whole_item(&widget);
            if action.is_empty() { whole.remove_css_class(DROP_HOVER) } else { whole.add_css_class(DROP_HOVER) }
        }
        action
    });
    let (weak_host, shown) = (host.clone(), widget.downgrade());
    target.connect_leave(move |target| {
        if let Some(widget) = shown.upgrade() {
            crate::dnd::whole_item(&widget).remove_css_class(DROP_HOVER);
        }
        if let Some(host) = weak_host.upgrade() {
            host.drop_leave(target);
        }
    });
    let (weak_item, weak_host, shown) = (list_item.downgrade(), host.clone(), widget.downgrade());
    target.connect_drop(move |target, value, _, _| {
        if let Some(widget) = shown.upgrade() {
            crate::dnd::whole_item(&widget).remove_css_class(DROP_HOVER);
        }
        match (weak_item.upgrade().as_ref().and_then(bound_item), weak_host.upgrade()) {
            (Some(item), Some(host)) => host.drop_on(&item, target, value),
            _ => false,
        }
    });
    widget.add_controller(target);
}

fn bound_item(list_item: &gtk::ListItem) -> Option<Rc<Item>> {
    list_item.item().as_ref().and_then(item_of)
}

/// Whether the event `gesture` is handling comes from a touchscreen.
fn by_touch(gesture: &gtk::GestureClick) -> bool {
    gesture.current_event_device().is_some_and(|device| device.source() == gtk::gdk::InputSource::Touchscreen)
}

/// The gestures of a row's (or tile's) `widget`: its menu, the middle click, and the primary click Files' layouts
/// read (`FileList_ItemTapped`, `FileList_DoubleTapped`); `name` is the item's name, where a slow second click renames.
fn row_gestures<H: RowHost>(
    widget: &gtk::Widget,
    list_item: &gtk::ListItem,
    host: &std::rc::Weak<H>,
    name: Option<&gtk::Label>,
) {
    let secondary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_SECONDARY).build();
    let (weak_item, weak_host) = (list_item.downgrade(), host.clone());
    let target = widget.downgrade();
    secondary.connect_pressed(move |gesture, _, x, y| {
        if let (Some(item), Some(host), Some(target)) = (weak_item.upgrade(), weak_host.upgrade(), target.upgrade()) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            host.row_menu(item.position(), &target, x, y);
        }
    });
    widget.add_controller(secondary);
    let middle = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_MIDDLE).build();
    let (weak_item, weak_host) = (list_item.downgrade(), host.clone());
    middle.connect_pressed(move |gesture, _, _, _| {
        if let (Some(item), Some(host)) = (weak_item.upgrade(), weak_host.upgrade()) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            host.row_middle(item.position());
        }
    });
    widget.add_controller(middle);
    // Before the list's own click (the list item, an ancestor): it selects as the button is let go, after this.
    let primary = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_PRIMARY).build();
    let (weak_item, weak_host) = (list_item.downgrade(), host.clone());
    primary.connect_pressed(move |gesture, presses, _, _| {
        if presses == 2
            && let (Some(item), Some(host)) = (weak_item.upgrade(), weak_host.upgrade())
            && host.row_double_pressed(item.position(), by_touch(gesture))
        {
            gesture.set_state(gtk::EventSequenceState::Claimed); // the list must not open it a second time
        }
    });
    let (weak_item, weak_host, target) = (list_item.downgrade(), host.clone(), widget.downgrade());
    let name = name.map(gtk::Label::downgrade);
    primary.connect_released(move |gesture, presses, x, y| {
        let (Some(item), Some(host), Some(target)) = (weak_item.upgrade(), weak_host.upgrade(), target.upgrade())
        else {
            return;
        };
        if presses != 1 {
            return;
        }
        let picked = target.pick(x, y, gtk::PickFlags::DEFAULT);
        let on_name = name.as_ref().and_then(glib::WeakRef::upgrade).is_some_and(|name| {
            picked.is_some_and(|p| p == name.clone().upcast::<gtk::Widget>() || p.is_ancestor(&name))
        });
        let modified = gesture
            .current_event_state()
            .intersects(gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::SHIFT_MASK);
        host.row_tapped(item.position(), Tap { on_name, touch: by_touch(gesture), modified });
    });
    widget.add_controller(primary);
}

/// Files' shortcut arrow (`ShortcutGlyphElement`, `App.ThemedIcons.Shortcut`): 10 px at the icon's bottom left in
/// Details; in Grid 16 px (its 12 px icon in a 16 px `Viewbox`), 14 in from the picture's square's bottom left.
const DETAILS_ARROW: (i32, i32) = (10, 0);
const GRID_ARROW: (i32, i32) = (16, 14);

/// Whether `item` is a shortcut (VIEW-25, `ListedItem.IsShortcut`): a symbolic link, or a launcher (a `.desktop`
/// file, Windows' `.lnk`: OPS-08, Q15).
#[must_use]
pub fn is_shortcut(item: &Item) -> bool {
    item.is_symlink || item.is_desktop_shortcut
}

/// `picture` with the shortcut arrow over it (`(size, inset)`), shown for a shortcut only.
fn with_arrow(picture: &gtk::Image, (size, inset): (i32, i32)) -> gtk::Overlay {
    let arrow = gtk::Image::from_icon_name(&crate::icons::layered("Shortcut"));
    arrow.set_pixel_size(size);
    arrow.set_halign(gtk::Align::Start);
    arrow.set_valign(gtk::Align::End);
    arrow.set_margin_start(inset);
    arrow.set_margin_bottom(inset);
    arrow.set_can_target(false);
    arrow.set_visible(false);
    arrow.add_css_class("explorer-shortcut-arrow");
    // as large as the picture (Details' IconBox), so the arrow is at its corner, not the row's
    let overlay = gtk::Overlay::builder().child(picture).valign(gtk::Align::Center).build();
    overlay.add_overlay(&arrow);
    overlay
}

/// The picture of an item's overlay, and its arrow, shown when `item` is a shortcut.
fn picture_of(overlay: &gtk::Overlay, item: &Item) -> Option<gtk::Image> {
    if let Some(arrow) =
        overlay.last_child().and_downcast::<gtk::Image>().filter(|a| a.has_css_class("explorer-shortcut-arrow"))
    {
        arrow.set_visible(is_shortcut(item));
    }
    overlay.child().and_downcast::<gtk::Image>()
}

/// The Name cell: icon and name (or the rename box), with the icon and row height of the Details size.
fn name_factory<H: RowHost>(host: &Rc<H>, icon_size: i32, row_height: i32) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let weak = Rc::downgrade(host);
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else { return };
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        cell.add_css_class("explorer-name-cell");
        cell.set_widget_name(ColumnId::Name.key());
        cell.set_size_request(-1, row_height);
        let image = gtk::Image::new();
        image.set_pixel_size(icon_size);
        follow_scale(&image);
        image.add_css_class("explorer-item-icon");
        let label = gtk::Label::new(None);
        label.set_hexpand(true);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        cell.append(&with_arrow(&image, DETAILS_ARROW));
        cell.append(&label);
        row_gestures(cell.upcast_ref(), list_item, &weak, Some(&label));
        item_dnd(cell.upcast_ref(), list_item, &weak);
        if let Some(host) = weak.upgrade() {
            host.made(cell.upcast_ref(), list_item);
        }
        list_item.set_child(Some(&cell));
    });
    let weak = Rc::downgrade(host);
    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(item), Some(cell)) = (bound_item(list_item), list_item.child().and_downcast::<gtk::Box>()) else {
            return;
        };
        let Some(overlay) = cell.first_child().and_downcast::<gtk::Overlay>() else { return };
        let Some(image) = picture_of(&overlay, &item) else { return };
        let Some(label) = overlay.next_sibling().and_downcast::<gtk::Label>() else { return };
        show_icon(&image, &icon_for(&item));
        label.set_text(&crate::display::name(&item));
        cell.set_opacity(if item.is_hidden || item.is_dot { DIM_OPACITY } else { 1.0 });
        list_item.set_accessible_label(&crate::display::name(&item));
        rename_in_place(&label, list_item, &weak, &item);
    });
    factory
}

/// Show the name of the item in `cell` (a row's Name cell, a tile) again, as its renaming starts or ends: the row
/// stays as it is, only its name turns into the rename box or back.
pub fn show_name<H: RowHost>(cell: &gtk::Widget, list_item: &gtk::ListItem, host: &std::rc::Weak<H>) {
    let label = cell.first_child().and_then(|picture| picture.next_sibling()).and_downcast::<gtk::Label>();
    if let (Some(label), Some(item)) = (label, bound_item(list_item)) {
        rename_in_place(&label, list_item, host, &item);
    }
}

/// What the rename box in `cell` says, while it is shown.
pub fn typed_name(cell: &gtk::Widget) -> Option<String> {
    let entry = cell.last_child().and_downcast::<gtk::Entry>().filter(WidgetExt::get_visible)?;
    Some(entry.text().to_string())
}

/// Show the rename box in place of an item's name, `label`, while it is renamed (VIEW-18). The box is made the first
/// time its row or tile is renamed: GTK keeps hundreds made, and a box in each made a large folder's first screen wait.
fn rename_in_place<H: RowHost>(label: &gtk::Label, list_item: &gtk::ListItem, host: &std::rc::Weak<H>, item: &Item) {
    let renaming = host.upgrade().and_then(|h| h.renaming()).is_some_and(|uri| uri == item.uri);
    let made = label.next_sibling().and_downcast::<gtk::Entry>();
    label.set_visible(!renaming);
    if let Some(entry) = &made {
        entry.set_visible(renaming);
    }
    if !renaming {
        return;
    }
    let entry = made.unwrap_or_else(|| rename_entry(label, list_item, host));
    let (initial, stem) = if item.is_desktop_shortcut {
        (item.name.as_str(), -1)
    } else {
        let stem_bytes = item.edit_name.len() - item.extension().len() - usize::from(!item.extension().is_empty());
        let stem_chars = i32::try_from(item.edit_name[..stem_bytes].chars().count()).unwrap_or(-1);
        (item.edit_name.as_str(), stem_chars)
    };
    entry.set_text(initial);
    let (host, uri) = (host.clone(), item.uri.clone());
    glib::idle_add_local_once(move || {
        // once its row is laid out, unless the renaming has ended (the user has gone somewhere else)
        if host.upgrade().and_then(|h| h.renaming()).is_some_and(|renamed| renamed == uri) {
            entry.grab_focus();
            entry.select_region(0, stem);
        }
    });
}

/// The rename box of an item, after its name's `label`: Enter commits, Escape cancels, leaving the entry commits (as
/// Files' rename box does).
fn rename_entry<H: RowHost>(label: &gtk::Label, list_item: &gtk::ListItem, host: &std::rc::Weak<H>) -> gtk::Entry {
    let entry = gtk::Entry::new();
    entry.add_css_class("explorer-rename");
    entry.update_property(&[gtk::accessible::Property::Label(strings::RENAME)]);
    entry.set_hexpand(true);
    EditableExt::set_alignment(&entry, if label.justify() == gtk::Justification::Center { 0.5 } else { 0.0 });
    if let Some(parent) = label.parent() {
        entry.insert_after(&parent, Some(label));
    }
    let (weak_item, weak_host) = (list_item.downgrade(), host.clone());
    entry.connect_activate(move |entry| {
        if let (Some(list_item), Some(host)) = (weak_item.upgrade(), weak_host.upgrade())
            && let Some(item) = bound_item(&list_item)
        {
            host.rename_done(&item, Some(entry.text().to_string()), true);
        }
    });
    let keys = gtk::EventControllerKey::new();
    let (weak_item, weak_host) = (list_item.downgrade(), host.clone());
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape
            && let (Some(list_item), Some(host)) = (weak_item.upgrade(), weak_host.upgrade())
            && let Some(item) = bound_item(&list_item)
        {
            host.rename_done(&item, None, true);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    entry.add_controller(keys);
    let focus = gtk::EventControllerFocus::new();
    let (weak_item, weak_host, weak_entry) = (list_item.downgrade(), host.clone(), entry.downgrade());
    focus.connect_leave(move |_| {
        if let (Some(list_item), Some(host), Some(entry)) =
            (weak_item.upgrade(), weak_host.upgrade(), weak_entry.upgrade())
            && let Some(item) = bound_item(&list_item)
            && host.renaming().as_deref() == Some(item.uri.as_str())
        {
            host.rename_left(&item, entry.text().to_string());
        }
    });
    entry.add_controller(focus);
    entry
}

fn text_factory<H: RowHost>(
    host: &Rc<H>,
    id: ColumnId,
    text: fn(&Item, Moment) -> String,
    when: Option<fn(&Item) -> Option<i64>>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let weak = Rc::downgrade(host);
    let clock = host.clock();
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else { return };
        let label = gtk::Label::new(None);
        label.set_xalign(0.0); // Files' columns all are, sizes too (DetailsLayoutRowPanel.cs: a TextBlock's default)
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.add_css_class("explorer-detail-cell");
        label.set_widget_name(id.key()); // which column's it is, for fitting the column (`fit_width`)
        row_gestures(label.upcast_ref(), list_item, &weak, None);
        item_dnd(label.upcast_ref(), list_item, &weak);
        list_item.set_child(Some(&label));
        if let Some(when) = when {
            let weak_item = list_item.downgrade();
            clock.keep(&label, move |label, now| {
                let item = weak_item.upgrade().as_ref().and_then(bound_item)?;
                clock::say(label, &text(&item, now));
                when(&item).map(Moment::local)
            });
        }
    });
    let clock = host.clock();
    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(item), Some(label)) = (bound_item(list_item), list_item.child().and_downcast::<gtk::Label>()) else {
            return;
        };
        label.set_text(&text(&item, Moment::now()));
        if when.is_some() {
            clock.wake();
        }
        label.set_opacity(if item.is_hidden || item.is_dot { DIM_OPACITY } else { 1.0 });
    });
    factory
}

/// The Details view's columns, each with the column it shows.
pub type Made = Vec<(gtk::ColumnViewColumn, ColumnId)>;

/// The row's padding before its first cell (`explorer.css`, `DefaultListViewItemStyle`'s 16).
const ROW_PADDING: i32 = 16;
/// GTK's grip of a column's divider: half of it each side of the column's end (`gtkcolumnview.c`'s `DRAG_WIDTH`).
const DIVIDER_GRIP: f64 = 8.0;
/// The class of the Name column's title (its title is over the names, after the icon).
const NAME_TITLE: &str = "explorer-name-title";

/// What GTK draws of column `id` besides Files' width of it, when it is the `first` shown: the row's padding, and
/// in the Name column the icon (Files' Icon column, which is a column of its own there).
#[must_use]
pub fn lead(id: ColumnId, first: bool, icon: i32) -> i32 {
    (if first { ROW_PADDING } else { 0 }) + (if id == ColumnId::Name { icon } else { 0 })
}

/// A Details view over `selection` with the columns `layout` shows at `location`, at the Details size `size` (an
/// index of [`DETAILS_SIZES`]); header clicks only report (the model sorts). Every column `location` has is made, in
/// `layout`'s order, the hidden ones not shown, so showing one is a change of its visibility.
pub fn details<H: RowHost>(
    host: &Rc<H>,
    selection: &gtk::MultiSelection,
    location: Location,
    size: usize,
    layout: &ColumnLayout,
) -> (gtk::ColumnView, Made) {
    let (icon, row) = DETAILS_SIZES[size.min(DETAILS_SIZES.len() - 1)];
    let view = gtk::ColumnView::new(Some(selection.clone()));
    view.add_css_class("explorer-details");
    view.set_reorderable(true);
    view.set_show_column_separators(false);
    view.set_show_row_separators(false);
    view.update_property(&[gtk::accessible::Property::Label(strings::DETAILS)]);
    let mut made = Vec::new();
    for id in layout.order().into_iter().filter(|id| columns::available(*id, location)) {
        let definition = column(id);
        let factory = if id == ColumnId::Name {
            name_factory(host, icon, row)
        } else {
            text_factory(host, id, definition.text, definition.when)
        };
        let made_column = gtk::ColumnViewColumn::new(Some(definition.title), Some(factory));
        made_column.set_resizable(true);
        made_column.set_visible(layout.shown(id));
        // A sorter makes the header clickable; the order itself is Files' and comes from the model.
        made_column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
        view.append_column(&made_column);
        made.push((made_column, id));
    }
    view.append_column(&filler());
    titles_fill_their_headers(&view, &made);
    titles_sort_on_click(&view, &made);
    set_widths(&view, &made, layout, icon);
    keep_widths_within_limits(&view, &made, icon);
    (view, made)
}

/// The header's place after the columns (`HeaderGrid`'s last `ColumnDefinition`): it takes the width the columns
/// leave, and GTK lets every column before it be resized (it never resizes its last).
fn filler() -> gtk::ColumnViewColumn {
    let column = gtk::ColumnViewColumn::new(None, Some(gtk::SignalListItemFactory::new()));
    column.set_expand(true);
    column.set_resizable(false);
    column
}

/// The header's place after the columns stays after them when it is dragged elsewhere.
pub fn keep_filler_last(view: &gtk::ColumnView, made: &Made) {
    let columns = view.columns();
    let last = columns.n_items().saturating_sub(1);
    let filler = columns
        .iter::<gtk::ColumnViewColumn>()
        .filter_map(Result::ok)
        .position(|c| !made.iter().any(|(m, _)| *m == c))
        .and_then(|at| columns.item(u32::try_from(at).ok()?).and_downcast::<gtk::ColumnViewColumn>());
    if let Some(filler) = filler
        && columns.item(last).as_ref() != Some(filler.upcast_ref())
    {
        view.insert_column(last, &filler);
    }
}

/// The columns, in the order they are in now, each with whether it is shown.
fn order(view: &gtk::ColumnView, made: &Made) -> Vec<(ColumnId, bool)> {
    view.columns()
        .iter::<gtk::ColumnViewColumn>()
        .filter_map(Result::ok)
        .filter_map(|c| made.iter().find(|(m, _)| *m == c).map(|(_, id)| (*id, c.is_visible())))
        .collect()
}

/// The columns shown, in the order they are shown now.
#[must_use]
pub fn shown_order(view: &gtk::ColumnView, made: &Made) -> Vec<ColumnId> {
    order(view, made).into_iter().filter(|(_, shown)| *shown).map(|(id, _)| id).collect()
}

/// Give each column its width in `layout`, with what GTK draws besides it ([`lead`]).
pub fn set_widths(view: &gtk::ColumnView, made: &Made, layout: &ColumnLayout, icon: i32) {
    let first = shown_order(view, made).first().copied();
    for (column, id) in made {
        column.set_fixed_width(layout.width(*id) + lead(*id, first == Some(*id), icon));
    }
}

/// The widths the user has given the columns shown (Files' widths: less what GTK draws besides them).
#[must_use]
pub fn widths(view: &gtk::ColumnView, made: &Made, icon: i32) -> Vec<(ColumnId, i32)> {
    let first = shown_order(view, made).first().copied();
    made.iter()
        .filter(|(column, _)| column.is_visible())
        .map(|(column, id)| (*id, column.fixed_width() - lead(*id, first == Some(*id), icon)))
        .collect()
}

/// A column dragged wider or narrower than Files lets it be (`MinLength`, `MaxLength`) is kept at the limit.
fn keep_widths_within_limits(view: &gtk::ColumnView, made: &Made, icon: i32) {
    for (column, id) in made {
        let (weak_view, made_now, id) = (view.downgrade(), made.clone(), *id);
        column.connect_fixed_width_notify(move |column| {
            let Some(view) = weak_view.upgrade() else { return };
            let first = shown_order(&view, &made_now).first() == Some(&id);
            let lead = lead(id, first, icon);
            let width = column.fixed_width();
            let within = (width - lead).clamp(columns::MIN_WIDTH, id.max_width()) + lead;
            if width >= 0 && width != within {
                column.set_fixed_width(within);
            }
        });
    }
}

/// What the header's pointer does besides GTK's own (`DetailsLayoutPage.xaml`'s `HeaderGrid`): `menu` at a secondary
/// click (its `ContextFlyout`), `fit` the column at a double click on its divider (`GridSplitter_DoubleTapped`), and
/// `changed` once a button is let go, when a divider or a header may have been dragged
/// (`GridSplitter_ManipulationCompleted`, `HeaderGrid_ReorderPointerReleased`).
pub fn header_pointer(
    view: &gtk::ColumnView,
    made: &Made,
    menu: impl Fn(&gtk::Widget, f64, f64) + 'static,
    fit: impl Fn(ColumnId) + 'static,
    changed: impl Fn() + 'static,
) {
    let Some(header) = view.first_child() else { return };
    // before the titles' own click (a title opens its column's GTK menu on a secondary click)
    let secondary = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_SECONDARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    secondary.connect_pressed(move |gesture, _, x, y| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if let Some(widget) = gesture.widget() {
            menu(&widget, x, y);
        }
    });
    header.add_controller(secondary);
    // A double press is counted here: GTK's own drag of the divider takes the first press's sequence, which a click
    // gesture would lose with its count.
    let raw = gtk::EventControllerLegacy::new();
    raw.set_propagation_phase(gtk::PropagationPhase::Capture);
    let last_press: std::cell::Cell<Option<(u32, f64, f64)>> = std::cell::Cell::new(None);
    let (weak_view, made) = (view.downgrade(), made.clone());
    raw.connect_event(move |raw, event| {
        let Some(view) = weak_view.upgrade() else { return glib::Propagation::Proceed };
        match event.event_type() {
            gtk::gdk::EventType::ButtonRelease => {
                let changed = &changed;
                changed();
            }
            gtk::gdk::EventType::ButtonPress
                if event
                    .downcast_ref::<gtk::gdk::ButtonEvent>()
                    .is_some_and(|b| b.button() == gtk::gdk::BUTTON_PRIMARY) =>
            {
                let Some((x, y)) = point_in(raw, event) else { return glib::Propagation::Proceed };
                let settings = view.settings();
                let (time, distance) = (
                    u32::try_from(settings.gtk_double_click_time()).unwrap_or_default(),
                    settings.gtk_double_click_distance(),
                );
                let twice = last_press.get().is_some_and(|(at, px, py)| {
                    event.time().wrapping_sub(at) <= time && (x - px).hypot(y - py) <= f64::from(distance)
                });
                last_press.set(if twice { None } else { Some((event.time(), x, y)) });
                if let Some(id) = twice.then(|| divider_at(&view, &made, x)).flatten() {
                    fit(id);
                    return glib::Propagation::Stop; // not a drag of the divider
                }
            }
            _ => {}
        }
        glib::Propagation::Proceed
    });
    header.add_controller(raw);
}

/// Where `event` is in the widget of `controller`.
fn point_in(controller: &gtk::EventControllerLegacy, event: &gtk::gdk::Event) -> Option<(f64, f64)> {
    let widget = controller.widget()?;
    let native = widget.native()?;
    let (x, y) = event.position()?;
    let (left, top) = native.surface_transform();
    #[allow(clippy::cast_possible_truncation)] // a point on screen
    let point = native.compute_point(&widget, &gtk::graphene::Point::new((x - left) as f32, (y - top) as f32))?;
    Some((f64::from(point.x()), f64::from(point.y())))
}

/// The header's titles shown, each with its column. A title is known by its text: GTK keeps the header's children
/// in the order the columns were made, and puts a dragged one last.
fn titles(view: &gtk::ColumnView, made: &Made) -> Vec<(gtk::Widget, ColumnId)> {
    let Some(header) = view.first_child() else { return Vec::new() };
    std::iter::successors(header.first_child(), gtk::Widget::next_sibling)
        .filter_map(|title| {
            let text = title_text(&title)?;
            let (_, id) = made.iter().find(|(column, _)| column.title().as_deref() == Some(text.as_str()))?;
            Some((title, *id))
        })
        .collect()
}

/// The text of a column's title.
fn title_text(title: &gtk::Widget) -> Option<String> {
    let row = title.first_child()?;
    std::iter::successors(row.first_child(), gtk::Widget::next_sibling)
        .find_map(|part| part.downcast::<gtk::Label>().ok())
        .map(|label| label.text().to_string())
}

/// The column whose divider (its end, in GTK's grip) is at `x` in the header.
fn divider_at(view: &gtk::ColumnView, made: &Made, x: f64) -> Option<ColumnId> {
    let header = view.first_child()?;
    titles(view, made).into_iter().find_map(|(title, id)| {
        let bounds = title.compute_bounds(&header).filter(|_| title.is_visible())?;
        let end = f64::from(bounds.x() + bounds.width());
        ((x - end).abs() <= DIVIDER_GRIP / 2.0).then_some(id)
    })
}

/// `ResizeColumnToFit` for column `id` of `view`: its longest text among `items`, and the width of a letter in the
/// longest of its texts shown (the cells GTK has made); None when there is nothing to fit to.
#[must_use]
pub fn fit_width(view: &gtk::ColumnView, id: ColumnId, items: &[Rc<Item>]) -> Option<i32> {
    let text = column(id).text;
    let now = Moment::now();
    let longest = items.iter().map(|item| text(item, now).chars().count()).max()?;
    // the cells' labels of the column (each cell's child is named after its column)
    let rows = view.last_child()?;
    let mut shown: Vec<gtk::Label> = Vec::new();
    for row in std::iter::successors(rows.first_child(), gtk::Widget::next_sibling) {
        for cell in std::iter::successors(row.first_child(), gtk::Widget::next_sibling) {
            let Some(child) = cell.first_child().filter(|c| c.widget_name() == id.key()) else { continue };
            let label = child.downcast_ref::<gtk::Label>().cloned().or_else(|| name_label(&child));
            shown.extend(label.filter(|l| !l.text().is_empty()));
        }
    }
    shown.sort_by_key(|label| std::cmp::Reverse(label.text().chars().count()));
    let per_letter: Vec<f64> = shown
        .iter()
        .take(columns::FIT_SAMPLES)
        .map(|label| {
            let text = label.text();
            let (width, _) = label.create_pango_layout(Some(&text)).pixel_size();
            f64::from(width) / f64::from(u32::try_from(text.chars().count()).unwrap_or(u32::MAX).max(1))
        })
        .collect();
    columns::fit_width(id, longest, &per_letter)
}

/// The name's label in a Name cell.
fn name_label(cell: &gtk::Widget) -> Option<gtk::Label> {
    cell.first_child()?.next_sibling().and_downcast::<gtk::Label>()
}

/// `DataGridHeader.xaml`: a column's title takes the header's width (its `*` column) and the sort caret its end (an
/// `Auto` column). GTK's column title packs its text and caret together at the start, the caret touching the text.
/// The Name column's title is marked: it is over the names, after the icon.
fn titles_fill_their_headers(view: &gtk::ColumnView, made: &Made) {
    for (title, id) in titles(view, made) {
        if id == ColumnId::Name {
            title.add_css_class(NAME_TITLE);
        }
        let Some(row) = title.first_child() else { continue };
        for part in std::iter::successors(row.first_child(), gtk::Widget::next_sibling) {
            part.set_hexpand(part.css_name() != SORT_CARET);
            // the title at the start of the width it now takes, as the header's TextBlock is
            if let Some(label) = part.downcast_ref::<gtk::Label>() {
                label.set_xalign(0.0);
            }
        }
    }
}

/// Workaround for a GTK 4.24 defect: a column title claims every press it gets (`gtkcolumnviewtitle.c`'s
/// `click_pressed_cb` is one call, `gtk_gesture_set_state (gesture, GTK_EVENT_SEQUENCE_CLAIMED)`), and that claim
/// denies the header's own drag (`header_drag_begin`, on the header in the capture phase, which claims only past the
/// drag threshold), so a header can never be dragged to another place (`HeaderGrid_ReorderPointerReleased`'s reorder,
/// COL-03). Seen in the test session: the header's drag began, the title's click claimed at the press, the drag was
/// denied before the first motion. So the title's own click is turned off, and a click of ours, which claims nothing at
/// the press, sorts at the release as GTK's `click_released_cb` does (`gtk_column_view_sorter_toggle_column`: the
/// column sorted by now is turned the other way, another column sorts ascending). The header's drag, once past its
/// threshold, claims the press, and the click is then denied: a dragged header does not sort.
fn titles_sort_on_click(view: &gtk::ColumnView, made: &Made) {
    for (title, id) in titles(view, made) {
        for controller in title.observe_controllers().iter::<glib::Object>().filter_map(Result::ok) {
            if let Some(own) = controller.downcast_ref::<gtk::GestureClick>() {
                own.set_propagation_phase(gtk::PropagationPhase::None);
            }
        }
        let click = gtk::GestureClick::builder().button(gtk::gdk::BUTTON_PRIMARY).build();
        let (weak_view, made) = (view.downgrade(), made.clone());
        click.connect_released(move |_, _, _, _| {
            let Some(view) = weak_view.upgrade() else { return };
            let Some((column, _)) = made.iter().find(|(_, made_id)| *made_id == id) else { return };
            let sorter = view.sorter().and_downcast::<gtk::ColumnViewSorter>();
            let turned = sorter.is_some_and(|sorter| {
                sorter.primary_sort_column().as_ref() == Some(column)
                    && sorter.primary_sort_order() == gtk::SortType::Ascending
            });
            view.sort_by_column(
                Some(column),
                if turned { gtk::SortType::Descending } else { gtk::SortType::Ascending },
            );
        });
        title.add_controller(click);
    }
}

/// GTK's name for a column title's sort caret.
const SORT_CARET: &str = "sort-indicator";

/// The most Grid columns `width` holds. GTK keeps 30 rows of `max_columns` tiles made around the visible place whatever
/// the real number of columns, so this must be a real bound: unbounded, the Grid made a tile for every item of a
/// 10 000-item folder (each announced to screen readers, which took minutes).
#[must_use]
pub fn columns_that_fit(width: i32, tile: i32) -> u32 {
    u32::try_from(width / tile.max(1)).unwrap_or(1).max(1)
}

/// Put `item`'s thumbnail in place of its icon, at the size of the cache that fits the picture drawn `drawn` pixels
/// wide (VIEW-12): the shared cache's, looked up through GIO, or else one made for it (`thumbnailing`), while it is
/// shown. Either is put only if the tile still shows that item by then.
fn show_thumbnail(image: &gtk::Image, list_item: &gtk::ListItem, item: &Rc<Item>, drawn: i32, shown: &Shown) {
    let bucket = Bucket::fitting(drawn, image.scale_factor());
    let (image, list_item) = (image.downgrade(), list_item.downgrade());
    let (uri, path, content_type) = (item.uri.clone(), item.path.clone(), item.content_type.clone());
    let shown = shown.clone();
    gio::File::for_uri(&uri).query_info_async(
        &thumbnails::attributes(bucket),
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT_IDLE,
        gio::Cancellable::NONE,
        move |info| {
            let Ok(info) = info else { return };
            match (thumbnails::cached(&info, bucket), path) {
                (Cached::Thumbnail(thumbnail), _) => put_thumbnail(&image, &list_item, &uri, &thumbnail),
                // only a local file can be given to a sandboxed thumbnailer
                (Cached::Missing, Some(path)) if shown.contains(&uri) => {
                    let (sender, receiver) = futures_channel::oneshot::channel::<Option<PathBuf>>();
                    let request = Request { path, uri: uri.clone(), content_type, bucket };
                    let wanted_uri = uri.clone();
                    Thumbnailing::shared().submit(
                        request,
                        Box::new(move || shown.contains(&wanted_uri)),
                        Box::new(move |made| {
                            let _ = sender.send(made); // the window may be gone
                        }),
                    );
                    glib::spawn_future_local(async move {
                        if let Ok(Some(thumbnail)) = receiver.await {
                            put_thumbnail(&image, &list_item, &uri, &thumbnail);
                        }
                    });
                }
                _ => {} // none, and none to be made
            }
        },
    );
}

/// Show `thumbnail` in `image` if its tile still shows the item at `uri`.
fn put_thumbnail(
    image: &glib::WeakRef<gtk::Image>,
    list_item: &glib::WeakRef<gtk::ListItem>,
    uri: &str,
    thumbnail: &Path,
) {
    if let (Some(image), Some(list_item)) = (image.upgrade(), list_item.upgrade())
        && bound_item(&list_item).is_some_and(|item| item.uri == uri)
    {
        // a picture, not a file icon: GTK draws an icon square, and a picture keeps its shape within the picture's
        // size (Files' thumbnail `Image` is `Stretch="Uniform"`)
        image.set_from_file(Some(thumbnail));
    }
}

/// A Grid view over `selection`, at the Grid size `size` (an index of [`GRID_WIDTHS`]).
///
/// Files shows thumbnails only where its icons are 48 pixels or more (`ShellViewModel.LoadThumbnailAsync`): never in
/// Details (16 to 32), at every Grid size (56 to 256).
pub fn grid<H: RowHost>(host: &Rc<H>, selection: &gtk::MultiSelection, size: usize) -> gtk::GridView {
    let (width, icon) = (grid_width(size), grid_icon(size));
    let factory = gtk::SignalListItemFactory::new();
    let shown = Shown::default();
    let weak = Rc::downgrade(host);
    factory.connect_setup(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else { return };
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tile.add_css_class("explorer-grid-tile");
        tile.set_size_request(width, -1);
        tile.set_halign(gtk::Align::Center);
        let image = gtk::Image::new();
        image.set_pixel_size(icon);
        follow_scale(&image);
        image.add_css_class("explorer-grid-picture");
        image.set_size_request(width, width); // with its margin (`explorer.css`)
        let label = gtk::Label::new(None);
        wraps(&label);
        label.set_lines(GRID_LABEL_LINES);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_justify(gtk::Justification::Center);
        label.set_valign(gtk::Align::Start);
        label.add_css_class("explorer-grid-name");
        tile.append(&with_arrow(&image, GRID_ARROW));
        tile.append(&label);
        row_gestures(tile.upcast_ref(), list_item, &weak, Some(&label));
        item_dnd(tile.upcast_ref(), list_item, &weak);
        if let Some(host) = weak.upgrade() {
            host.made(tile.upcast_ref(), list_item);
        }
        list_item.set_child(Some(&tile));
    });
    let weak = Rc::downgrade(host);
    let showing = shown.clone();
    factory.connect_bind(move |_, object| {
        let Some(list_item) = object.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(item), Some(tile)) = (bound_item(list_item), list_item.child().and_downcast::<gtk::Box>()) else {
            return;
        };
        showing.show(&item.uri);
        let Some(overlay) = tile.first_child().and_downcast::<gtk::Overlay>() else { return };
        let Some(image) = picture_of(&overlay, &item) else { return };
        let Some(label) = overlay.next_sibling().and_downcast::<gtk::Label>() else { return };
        show_icon(&image, &icon_for(&item));
        if !item.is_dir && crate::display::thumbnails() {
            show_thumbnail(&image, list_item, &item, icon, &showing);
        }
        label.set_text(&crate::display::name(&item));
        tile.set_opacity(if item.is_hidden || item.is_dot { DIM_OPACITY } else { 1.0 });
        list_item.set_accessible_label(&crate::display::name(&item));
        rename_in_place(&label, list_item, &weak, &item);
    });
    factory.connect_unbind(move |_, object| {
        if let Some(item) = object.downcast_ref::<gtk::ListItem>().and_then(bound_item) {
            shown.hide(&item.uri); // its thumbnail, if not made yet, is not wanted any more
        }
    });
    let view = gtk::GridView::new(Some(selection.clone()), Some(factory));
    view.add_css_class("explorer-grid");
    view.set_max_columns(columns_that_fit(GRID_WIDTH_UNSIZED, width)); // until it is sized (Tab::fit_columns)
    view.update_property(&[gtk::accessible::Property::Label(strings::GRID)]);
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_have_files_titles_and_leads() {
        let titles: Vec<&str> = columns::BUILT_IN.iter().map(|id| column(*id).title).collect();
        assert_eq!(titles, ["Name", "Path", "Original path", "Date deleted", "Date modified", "Type", "Size"]);
        assert_eq!(parent_of("/home/u/a.txt"), "/home/u");
        // GTK draws the row's padding in the first column and the icon in Name's, besides Files' width
        assert_eq!(lead(ColumnId::Name, true, 16), 32);
        assert_eq!(lead(ColumnId::Name, false, 24), 24);
        assert_eq!(lead(ColumnId::Size, true, 16), 16);
        assert_eq!(lead(ColumnId::Size, false, 16), 0);
    }

    #[test]
    fn the_sizes_are_files() {
        // LayoutSizeKindHelper: Details icons 16/16/20/24/32 on rows 28/36/40/44/48
        assert_eq!(DETAILS_SIZES.map(|(icon, _)| icon), [16, 16, 20, 24, 32]);
        assert_eq!(DETAILS_SIZES.map(|(_, row)| row), [28, 36, 40, 44, 48]);
        // Grid: tiles 80 to 300 by 20; icons 96, 128 up to Large, 256 above, within the tile less its margins
        assert_eq!((grid_width(0), grid_width(7), grid_width(11)), (80, 220, 300));
        let icons: Vec<i32> = (0..GRID_WIDTHS.len()).map(grid_icon).collect();
        assert_eq!(icons, [56, 76, 96, 116, 128, 128, 128, 128, 216, 236, 256, 256]);
        assert_eq!((DETAILS_SIZES[DETAILS_DEFAULT], grid_width(GRID_DEFAULT)), ((16, 36), 220));
        assert_eq!(columns_that_fit(1000, 220), 4);
        assert_eq!(columns_that_fit(50, 220), 1);
    }
}
