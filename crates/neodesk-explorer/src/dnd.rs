// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Drag and drop (OPS-16) with GTK: what is dragged (a file list, `text/uri-list` for other apps), the picture that
//! follows the pointer (a tile as it looks, 0.8 opaque: `ListViewItemDragThemeOpacity`; a row of Details as its icon and
//! name, below the row the pointer is on; a count when there are several; the caption "Move to Documents" once over a
//! place that takes them), and what a drop target needs to choose with Files' rules (`neodesk_explorer_core::drop`): the items, whether they come from File Explorer itself, the keys
//! held, and the actions the source allows.
//!
//! Items dropped from another app are only ever copied, moved or linked: nothing they name is run, and a name clash is
//! asked about in the conflicts dialog like any other.

use std::cell::RefCell;
use std::os::unix::fs::MetadataExt;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use neodesk_explorer_core::drop::{Decision, Dragged, Effect, Modifiers};

use crate::icons;

/// The least width of the dragged items' picture, so the caption fits below a Grid tile.
const CAPTION_WIDTH: i32 = 240;
/// `ListViewItemDragThemeOpacity`.
const DRAG_OPACITY: f64 = 0.8;
/// How far to the right of the pointer a row's picture starts.
const ROW_PICTURE_RIGHT: i32 = 12;
/// The longest name a row's picture shows, in characters.
const ROW_PICTURE_CHARS: i32 = 40;
/// How long dragged items are held over a folder before it opens (`Constants.DragAndDrop.HoverToOpenTimespan`).
pub const HOVER_TO_OPEN_MS: u64 = 1300;

/// The picture of the drag under way from this process, and its caption.
struct Shown {
    drag: gdk::Drag,
    caption: gtk::Box,
    glyph: gtk::Image,
    text: gtk::Label,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
    /// The items of the drop being read, with their filesystems (read once a drop, not at every motion).
    static OFFERED: RefCell<Option<(glib::WeakRef<gdk::Drop>, Vec<Dragged>)>> = const { RefCell::new(None) };
}

/// The filesystem a local file is on.
#[must_use]
pub fn device_of(file: &gio::File) -> Option<u64> {
    file.path().and_then(|path| std::fs::metadata(path).ok()).map(|meta| meta.dev())
}

/// The widget that shows a whole item: its row in Details (`row`), its tile in Grid (`child`), or itself.
pub fn whole_item(widget: &gtk::Widget) -> gtk::Widget {
    let mut at = Some(widget.clone());
    while let Some(widget) = at {
        if matches!(widget.css_name().as_str(), "row" | "child") {
            return widget;
        }
        at = widget.parent();
    }
    widget.clone()
}

/// A drag prepared: how many items, where the press was, and the widget whose picture follows the pointer. The widget
/// is held weakly, and only until the drag begins: a row of Details or a tile of Grid belongs to its list, and one kept
/// alive after its item left the list (the item the drag moved away) made the list free through it when it was taken
/// down (a crash when the folder's view was next replaced).
type Started = (usize, f64, f64, glib::WeakRef<gtk::Widget>);

/// Let `widget` be dragged: `files` gives the items at the moment the drag starts from a point of it, and the widget
/// whose picture follows the pointer (none: no drag); `ended` is told when the drag ends.
pub fn drag_source(
    widget: &gtk::Widget,
    files: impl Fn(f64, f64) -> Option<(Vec<gio::File>, gtk::Widget)> + 'static,
    ended: impl Fn() + 'static,
) {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK);
    // the number of items and where the press was, from `prepare` to `drag-begin`
    let start: std::rc::Rc<RefCell<Option<Started>>> = std::rc::Rc::default();
    let started = std::rc::Rc::clone(&start);
    source.connect_prepare(move |_, x, y| {
        let (files, shown) = files(x, y).filter(|(files, _)| !files.is_empty())?;
        started.replace(Some((files.len(), x, y, shown.downgrade())));
        Some(gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
    });
    source.connect_drag_begin(move |source, drag| {
        let Some(widget) = source.widget() else { return };
        let Some((count, x, y, item)) = start.take() else { return };
        let Some(item) = item.upgrade() else { return };
        #[allow(clippy::cast_possible_truncation)] // a point inside a row
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = widget.compute_point(&item, &point).unwrap_or(point);
        begin(drag, &item, count, f64::from(point.x()), f64::from(point.y()));
    });
    source.connect_drag_end(move |_, _, _| {
        SHOWN.with(|shown| shown.replace(None));
        ended();
    });
    widget.add_controller(source);
}

/// `widget` as it looks now.
fn picture_of(widget: &gtk::Widget) -> gtk::Picture {
    let picture = gtk::Picture::for_paintable(&gtk::WidgetPaintable::new(Some(widget)).current_image());
    picture.set_can_shrink(false);
    picture
}

/// The picture of `item` when it is a row of Details: its icon and its name. All of the row, as wide as the window,
/// would cover the name of the folder it is held over.
fn row_picture(item: &gtk::Widget) -> Option<gtk::Box> {
    let name = std::iter::successors(item.first_child(), WidgetExt::next_sibling)
        .filter_map(|cell| cell.first_child())
        .find(|shown| shown.has_css_class("explorer-name-cell"))?;
    let icon = name.first_child()?;
    let label = icon.next_sibling().and_downcast::<gtk::Label>()?;
    let icon = picture_of(&icon);
    icon.set_opacity(name.opacity()); // a hidden item's is dimmed
    let text = gtk::Label::new(Some(&label.text()));
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(ROW_PICTURE_CHARS);
    let picture = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    picture.add_css_class("explorer-drag-item");
    picture.set_halign(gtk::Align::Start);
    picture.append(&icon);
    picture.append(&text);
    Some(picture)
}

#[allow(clippy::cast_possible_truncation)] // a point inside a row
fn begin(drag: &gdk::Drag, item: &gtk::Widget, count: usize, x: f64, y: f64) {
    let badge = (count > 1).then(|| {
        let badge = gtk::Label::new(Some(&count.to_string()));
        badge.add_css_class("explorer-drag-badge");
        badge
    });
    let (picture, hotspot): (gtk::Widget, _) = if let Some(row) = row_picture(item) {
        if let Some(badge) = badge {
            badge.set_valign(gtk::Align::Center);
            row.append(&badge);
        }
        // a row lower than the pointer: it covers nothing of the row the pointer is on
        (row.upcast(), (-ROW_PICTURE_RIGHT, -item.height()))
    } else {
        let picture = picture_of(item);
        picture.set_opacity(DRAG_OPACITY);
        let overlay = gtk::Overlay::builder().child(&picture).build();
        if let Some(badge) = badge {
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Start);
            overlay.add_overlay(&badge);
        }
        (overlay.upcast(), (x as i32, y as i32))
    };
    let glyph = gtk::Image::new();
    glyph.add_css_class("explorer-drag-glyph");
    let text = gtk::Label::new(None);
    let caption = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    caption.add_css_class("explorer-drag-caption");
    caption.set_halign(gtk::Align::Start);
    caption.append(&glyph);
    caption.append(&text);
    // Wayland drag surfaces preserve their initial size, so keep the caption allocated at zero opacity until shown.
    caption.set_opacity(0.0);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let visual = gtk::Box::new(gtk::Orientation::Vertical, 0);
    visual.set_size_request(CAPTION_WIDTH, -1);
    visual.add_css_class("explorer-drag-visual");
    visual.append(&picture);
    visual.append(&caption);
    let icon = gtk::DragIcon::for_drag(drag);
    // the picture is a window of its own: the window's palette (`fluent.css`)
    if let Some(root) = item.root() {
        for class in root.css_classes().iter().filter(|class| class.starts_with("fluent-")) {
            icon.add_css_class(class);
        }
    }
    icon.set_child(Some(&visual));
    drag.set_hotspot(hotspot.0, hotspot.1);
    SHOWN.with(|shown| shown.replace(Some(Shown { drag: drag.clone(), caption, glyph, text })));
}

/// The drag under way from this process, if any: the caption its picture shows (None while it shows none), and the
/// action the place under the pointer took, as the compositor told the source (`selected-action`: it is known there,
/// so a release now drops with it). What the test socket's `drag` request reports.
#[must_use]
pub fn under_way() -> Option<(Option<String>, gdk::DragAction)> {
    SHOWN.with(|shown| {
        shown.borrow().as_ref().map(|shown| {
            let caption = (shown.caption.opacity() > 0.0).then(|| shown.text.text().to_string());
            (caption, shown.drag.selected_action())
        })
    })
}

/// Show `decision`'s caption on the picture of `drop`'s drag, when the drag is this process's (another app draws its
/// own picture).
pub fn show_caption(drop: Option<&gdk::Drop>, decision: Option<&Decision>) {
    SHOWN_COUNT.set(SHOWN_COUNT.get() + 1);
    let drag = drop.and_then(gdk::Drop::drag);
    SHOWN.with(|shown| {
        let shown = shown.borrow();
        let Some(shown) = shown.as_ref().filter(|s| drag.as_ref() == Some(&s.drag)) else { return };
        shown.caption.set_opacity(if decision.is_some() { 1.0 } else { 0.0 });
        if let Some(decision) = decision {
            let glyph = match decision.effect {
                Effect::Copy => "Copy",
                Effect::Link | Effect::OpenWith => "Shortcut",
                Effect::Move | Effect::Pin => "Actions.Moving",
            };
            shown.glyph.set_icon_name(Some(&icons::name(glyph)));
            shown.text.set_text(&decision.caption);
        }
    });
}

thread_local! {
    /// Counts the captions shown: a target left hides the caption unless another one showed its own since.
    static SHOWN_COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The items left `target`: its caption goes, unless the target they went on to shows its own (GTK tells a target
/// it was left after the one inside it was entered).
pub fn left(target: &gtk::DropTarget) {
    let drop = target.current_drop();
    let count = SHOWN_COUNT.get();
    glib::idle_add_local_once(move || {
        if SHOWN_COUNT.get() == count {
            show_caption(drop.as_ref(), None);
        }
    });
}

/// A drop target for dragged files (preloaded, so the items are known while they are held over it).
#[must_use]
pub fn file_target() -> gtk::DropTarget {
    let target = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK,
    );
    target.set_preload(true);
    target
}

/// The items `target`'s drop offers, with their filesystems, and whether they come from File Explorer itself.
#[must_use]
pub fn offered(target: &gtk::DropTarget) -> Option<(Vec<Dragged>, bool)> {
    let drop = target.current_drop()?;
    let inside = drop.drag().is_some();
    let known = OFFERED.with(|offered| {
        offered.borrow().as_ref().filter(|(of, _)| of.upgrade().as_ref() == Some(&drop)).map(|(_, items)| items.clone())
    });
    if let Some(items) = known {
        return Some((items, inside));
    }
    let files = target.value()?.get::<gdk::FileList>().ok()?.files();
    let items: Vec<Dragged> =
        files.iter().map(|file| Dragged { uri: file.uri().to_string(), device: device_of(file) }).collect();
    OFFERED.with(|offered| offered.replace(Some((drop.downgrade(), items.clone()))));
    Some((items, inside))
}

/// The files of a drop's value.
#[must_use]
pub fn files_of(value: &glib::Value) -> Vec<String> {
    value.get::<gdk::FileList>().map_or_default(|list| list.files().iter().map(|f| f.uri().to_string()).collect())
}

/// The keys held now (`DragDropModifiers`), as this process's keyboard knows them.
#[must_use]
pub fn modifiers(widget: &impl IsA<gtk::Widget>) -> Modifiers {
    let state = widget
        .display()
        .default_seat()
        .and_then(|seat| seat.keyboard())
        .map_or(gdk::ModifierType::empty(), |keyboard| keyboard.modifier_state());
    Modifiers {
        control: state.contains(gdk::ModifierType::CONTROL_MASK),
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
    }
}

/// `decision` within what `drop`'s source allows: a move it does not allow is a copy (a source that only lets its
/// items be copied keeps them), anything else it does not allow is refused.
#[must_use]
pub fn allowed(drop: Option<&gdk::Drop>, decision: Option<Decision>) -> Option<Decision> {
    let decision = decision?;
    let actions = drop.map_or(gdk::DragAction::empty(), gdk::Drop::actions);
    let needs = action_of(decision.effect);
    if actions.contains(needs) {
        return Some(decision);
    }
    if decision.effect == Effect::Move && actions.contains(gdk::DragAction::COPY) {
        let caption = decision.caption.replacen(
            neodesk_explorer_core::drop::MOVE_TO.trim_end_matches(" {0}"),
            neodesk_explorer_core::drop::COPY_TO.trim_end_matches(" {0}"),
            1,
        );
        return Some(Decision { effect: Effect::Copy, caption });
    }
    None
}

/// The GDK action of an effect (what the source is told). Wayland's drag and drop has no link action: a link or an
/// open with a program is told as a copy, which leaves the items where they are, as both do.
#[must_use]
pub fn action_of(effect: Effect) -> gdk::DragAction {
    match effect {
        Effect::Move | Effect::Pin => gdk::DragAction::MOVE,
        Effect::Copy | Effect::Link | Effect::OpenWith => gdk::DragAction::COPY,
    }
}

/// Answer a motion over a target: the action to show, and the caption on this process's picture.
#[must_use]
pub fn answer(target: &gtk::DropTarget, decision: Option<&Decision>) -> gdk::DragAction {
    let drop = target.current_drop();
    show_caption(drop.as_ref(), decision);
    decision.map_or(gdk::DragAction::empty(), |d| action_of(d.effect))
}

/// A timer that runs `then` once dragged items have been held over the same place for [`HOVER_TO_OPEN_MS`]
/// (`DragOverTimer`'s debounce): it runs once for each place held over.
#[derive(Default)]
pub struct Hover {
    key: RefCell<Option<String>>,
    timer: std::rc::Rc<RefCell<Option<glib::SourceId>>>,
}

impl Hover {
    /// Held over `key` now (None: over nothing that opens): a new place starts the wait again.
    pub fn over(&self, key: Option<String>, then: impl FnOnce() + 'static) {
        if key.is_some() && *self.key.borrow() == key {
            return;
        }
        self.stop();
        let Some(key) = key else { return };
        self.key.replace(Some(key));
        let timer = std::rc::Rc::clone(&self.timer);
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(HOVER_TO_OPEN_MS), move || {
            timer.borrow_mut().take(); // fired: nothing to remove
            then();
        });
        self.timer.replace(Some(id));
    }

    /// Nothing is held over it any more.
    pub fn stop(&self) {
        self.key.take();
        let waiting = self.timer.borrow_mut().take();
        if let Some(id) = waiting {
            id.remove();
        }
    }
}
