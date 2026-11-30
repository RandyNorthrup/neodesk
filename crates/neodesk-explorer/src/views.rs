// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Details and Grid layouts (VIEW-01, VIEW-02, VIEW-05, COL-01, COL-04, COL-05): how a row or a tile shows an
//! item. Files' `DetailsLayoutPage.xaml` and `GridLayoutPage.xaml` are the structure: Details is a column view with
//! Name (icon and name), Date modified, Type and Size, plus Original path and Date deleted in the Recycle Bin and
//! Path in search results; Grid is tiles with a large icon (or the cached thumbnail) over the name.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_explorer_core::dates::Moment;
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::options::SortOption;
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
/// The least height a Details row has (Compact's).
pub const SMALLEST_ROW: i32 = DETAILS_SIZES[0].1;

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

/// The width the Grid is taken to have before it is sized.
const GRID_WIDTH_UNSIZED: i32 = 1024;

/// Which columns a folder shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Columns {
    /// An ordinary folder.
    Folder,
    /// The Recycle Bin.
    RecycleBin,
    /// Search results.
    Search,
}

/// A Details column: its title, what it sorts by, and the text it shows.
#[derive(Clone, Copy)]
pub struct Column {
    /// The header.
    pub title: &'static str,
    /// The sort option its header sets.
    pub sort: SortOption,
    /// The text of a cell.
    pub text: fn(&Item, Moment) -> String,
    /// The moment a cell's text is of (Unix seconds), for a column of dates.
    pub when: Option<fn(&Item) -> Option<i64>>,
    /// Whether it takes the spare width.
    pub expand: bool,
    /// Its width at first.
    pub width: i32,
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
    value.map(|v| crate::display::date(now, Moment::local(v))).unwrap_or_default()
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

const NAME_WIDTH: i32 = 280;
const DATE_WIDTH: i32 = 200;
const TYPE_WIDTH: i32 = 160;
const SIZE_WIDTH: i32 = 100;
const PATH_WIDTH: i32 = 280;

/// The columns of `kind`, in Files' order.
#[must_use]
pub fn columns(kind: Columns) -> Vec<Column> {
    let name = Column {
        title: strings::NAME,
        sort: SortOption::Name,
        text: |i, _| crate::display::name(i),
        when: None,
        expand: true,
        width: NAME_WIDTH,
    };
    let modified = Column {
        title: strings::DATE_MODIFIED,
        sort: SortOption::DateModified,
        text: |i, now| date(i.modified, now),
        when: Some(|i| i.modified),
        expand: false,
        width: DATE_WIDTH,
    };
    let kind_column = Column {
        title: strings::TYPE,
        sort: SortOption::FileType,
        text: |i, _| i.type_name.clone(),
        when: None,
        expand: false,
        width: TYPE_WIDTH,
    };
    let size_column = Column {
        title: strings::SIZE,
        sort: SortOption::Size,
        text: |i, _| size_text(i),
        when: None,
        expand: false,
        width: SIZE_WIDTH,
    };
    match kind {
        Columns::Folder => vec![name, modified, kind_column, size_column],
        Columns::RecycleBin => vec![
            name,
            Column {
                title: strings::ORIGINAL_PATH,
                sort: SortOption::OriginalFolder,
                text: |i, _| i.trash.as_ref().map(|t| parent_of(&t.original_path)).unwrap_or_default(),
                when: None,
                expand: false,
                width: PATH_WIDTH,
            },
            Column {
                title: strings::DATE_DELETED,
                sort: SortOption::DateDeleted,
                text: |i, now| date(i.trash.as_ref().and_then(|t| t.deleted), now),
                when: Some(|i| i.trash.as_ref().and_then(|t| t.deleted)),
                expand: false,
                width: DATE_WIDTH,
            },
            kind_column,
            size_column,
        ],
        Columns::Search => vec![
            name,
            Column {
                title: strings::PATH,
                sort: SortOption::Path,
                text: |i, _| i.location.clone(),
                when: None,
                expand: false,
                width: PATH_WIDTH,
            },
            modified,
            kind_column,
            size_column,
        ],
    }
}

fn parent_of(path: &str) -> String {
    Path::new(path).parent().map(|p| p.display().to_string()).unwrap_or_default()
}

/// The theme icon of `item`: a user's own folder's (Documents, Downloads …) for one, as in Windows, else its type's;
/// the theme's largest drawing of it, as Windows scales its large icons to every size.
#[must_use]
pub fn icon_for(item: &Item) -> gio::Icon {
    // the user's own folders have their own icons in the list too, as Windows' shell gives Files them
    let special = item.is_dir.then(|| crate::icons::special_folder_icon(item.target_uri.as_ref().unwrap_or(&item.uri)));
    let mut names: Vec<&str> = special.flatten().into_iter().collect();
    names.extend(item.icon_names.iter().map(String::as_str));
    names.push(if item.is_dir { "folder" } else { "text-x-generic" });
    crate::icons::largest(&gio::ThemedIcon::from_names(&names).upcast())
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
    /// A secondary click (or Menu key) on the row at `position`; `x`, `y` in `widget`'s coordinates.
    fn row_menu(&self, position: u32, widget: &gtk::Widget, x: f64, y: f64);
    /// A middle click on the row at `position`.
    fn row_middle(&self, position: u32);
    /// A primary click on the row at `position` was let go.
    fn row_tapped(&self, position: u32, tap: Tap);
    /// The second press of a double click on the row at `position` (`touch`: with a finger). True when the item was
    /// opened by the first click already (VIEW-19), so the double click must not open it again.
    fn row_double_pressed(&self, position: u32, touch: bool) -> bool;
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
    item.is_symlink || gio::content_type_is_a(&item.content_type, "application/x-desktop")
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
        cell.set_size_request(-1, row_height);
        let image = gtk::Image::new();
        image.set_pixel_size(icon_size);
        image.add_css_class("explorer-item-icon");
        let label = gtk::Label::new(None);
        label.set_hexpand(true);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        cell.append(&with_arrow(&image, DETAILS_ARROW));
        cell.append(&label);
        row_gestures(cell.upcast_ref(), list_item, &weak, Some(&label));
        item_dnd(cell.upcast_ref(), list_item, &weak);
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
        image.set_from_gicon(&icon_for(&item));
        label.set_text(&crate::display::name(&item));
        cell.set_opacity(if item.is_hidden || item.is_dot { DIM_OPACITY } else { 1.0 });
        list_item.set_accessible_label(&crate::display::name(&item));
        rename_in_place(&label, list_item, &weak, &item);
    });
    factory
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
    entry.set_text(&item.edit_name);
    let stem = item.edit_name.len() - item.extension().len() - usize::from(!item.extension().is_empty());
    let stem = i32::try_from(item.edit_name[..stem].chars().count()).unwrap_or(-1);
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
            host.rename_done(&item, Some(entry.text().to_string()), false);
        }
    });
    entry.add_controller(focus);
    entry
}

fn text_factory<H: RowHost>(
    host: &Rc<H>,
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

/// A Details view over `selection` with the columns of `kind`, at the Details size `size` (an index of
/// [`DETAILS_SIZES`]); header clicks only report (the model sorts).
pub fn details<H: RowHost>(
    host: &Rc<H>,
    selection: &gtk::MultiSelection,
    kind: Columns,
    size: usize,
) -> (gtk::ColumnView, Vec<(gtk::ColumnViewColumn, SortOption)>) {
    let (icon, row) = DETAILS_SIZES[size.min(DETAILS_SIZES.len() - 1)];
    let view = gtk::ColumnView::new(Some(selection.clone()));
    view.add_css_class("explorer-details");
    view.set_reorderable(true);
    view.set_show_column_separators(false);
    view.set_show_row_separators(false);
    view.set_enable_rubberband(true); // RectangleSelection (VIEW-17)
    view.update_property(&[gtk::accessible::Property::Label(strings::DETAILS)]);
    let mut made = Vec::new();
    let shown = crate::display::now();
    let (dates, types, sizes) = shown.columns;
    let wanted = |column: &Column| match column.sort {
        SortOption::DateModified => dates,
        SortOption::FileType => types,
        SortOption::Size => sizes,
        _ => true,
    };
    for (index, column) in columns(kind).into_iter().filter(wanted).enumerate() {
        let factory =
            if index == 0 { name_factory(host, icon, row) } else { text_factory(host, column.text, column.when) };
        let made_column = gtk::ColumnViewColumn::new(Some(column.title), Some(factory));
        made_column.set_resizable(true);
        // fitted, a column is as wide as what it shows (-1: its content's width), the name's too
        made_column.set_expand(column.expand && !shown.fit_columns);
        made_column.set_fixed_width(if shown.fit_columns { -1 } else { column.width });
        // A sorter makes the header clickable; the order itself is Files' and comes from the model.
        made_column.set_sorter(Some(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)));
        view.append_column(&made_column);
        made.push((made_column, column.sort));
    }
    titles_fill_their_headers(&view);
    (view, made)
}

/// `DataGridHeader.xaml`: a column's title takes the header's width (its `*` column) and the sort caret its end (an
/// `Auto` column). GTK's column title packs its text and caret together at the start, the caret touching the text.
fn titles_fill_their_headers(view: &gtk::ColumnView) {
    let Some(header) = view.first_child() else { return };
    for title in std::iter::successors(header.first_child(), gtk::Widget::next_sibling) {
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
        image.set_from_gicon(&icon_for(&item));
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
    view.set_enable_rubberband(true); // RectangleSelection (VIEW-17)
    view.set_max_columns(columns_that_fit(GRID_WIDTH_UNSIZED, width)); // until it is sized (Tab::fit_columns)
    view.update_property(&[gtk::accessible::Property::Label(strings::GRID)]);
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_follow_files_layout_pages() {
        let titles = |k| columns(k).iter().map(|c| c.title).collect::<Vec<_>>();
        assert_eq!(titles(Columns::Folder), ["Name", "Date modified", "Type", "Size"]);
        assert_eq!(titles(Columns::RecycleBin), ["Name", "Original path", "Date deleted", "Type", "Size"]);
        assert_eq!(titles(Columns::Search), ["Name", "Path", "Date modified", "Type", "Size"]);
        assert_eq!(parent_of("/home/u/a.txt"), "/home/u");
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
