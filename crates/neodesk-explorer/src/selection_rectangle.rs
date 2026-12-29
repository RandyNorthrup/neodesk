// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/UserControls/Selection/RectangleSelection_ListViewBase.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Layouts/DetailsLayoutPage.xaml (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Views/Layouts/BaseGroupableLayoutPage.cs (MIT)

//! The selection rectangle of Details and Grid (VIEW-17), on the same rules for both, as Files puts
//! `RectangleSelection` on each layout's list (`DetailsLayoutPage.xaml.cs` 131, `GridLayoutPage.xaml.cs` 182): a
//! press on the list's empty space starts it, each move of the pointer draws it and selects at once the items it meets
//! (`neodesk_explorer_core::rectangle`), a move near the top or bottom scrolls, and the release ends it and gives the
//! list the keyboard (`SelectionRectangle_SelectionEnded`). A press on an item is the item's: a move drags it (OPS-16).
//!
//! GTK's own rubber band (`gtk_list_base_set_enable_rubberband`) cannot do this: while it is drawn it only marks the
//! items it meets with the ACTIVE state, and selects them when the button is let go (`gtklistbase.c` 4.24.1,
//! `gtk_list_base_update_rubberband_selection` 1855-1885 and `gtk_list_base_drag_end` 1956-1979), with nothing public
//! to select from as it moves. It is left off, and Files' is ported over the list instead.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use neodesk_explorer_core::rectangle::{Drawn, Rect, Selection};

use crate::model::{ItemModel, item_of};

/// The class of the rectangle drawn (`explorer.css`: Files' `SelectionRectangle`).
const SHAPE: &str = "explorer-selection-rectangle";
/// The nodes of the list itself: a press on them is a press on its empty space.
const EMPTY_SPACE: [&str; 3] = ["listview", "gridview", "columnview"];

/// A row or tile made by a layout, and the list item it shows.
type Made = (glib::WeakRef<gtk::Widget>, glib::WeakRef<gtk::ListItem>);

/// The rectangle of one tab's list.
pub struct Rectangles {
    scroller: gtk::ScrolledWindow,
    selection: gtk::MultiSelection,
    model: ItemModel,
    canvas: gtk::Fixed,
    shape: gtk::Box,
    /// Every row and tile the layouts made (GTK keeps each with its list item, showing one item at a time).
    made: RefCell<Vec<Made>>,
    active: RefCell<Option<Selection<String>>>,
    /// The frame clock followed while a rectangle is drawn.
    frames: RefCell<Option<(gtk::gdk::FrameClock, glib::SignalHandlerId)>>,
    ended: RefCell<Option<Box<dyn Fn()>>>,
}

impl Rectangles {
    /// The rectangle over `scroller`, which shows the items of `model` selected in `selection`; the widget to show in
    /// the scroller's place (the scroller, the rectangle's canvas over it: Files' `Canvas` over the list).
    pub fn new(
        scroller: &gtk::ScrolledWindow,
        selection: &gtk::MultiSelection,
        model: &ItemModel,
    ) -> (Rc<Self>, gtk::Overlay) {
        let shape = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        shape.add_css_class(SHAPE);
        shape.set_visible(false);
        let canvas = gtk::Fixed::new();
        canvas.set_can_target(false);
        canvas.put(&shape, 0.0, 0.0);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(scroller));
        overlay.add_overlay(&canvas);
        overlay.set_clip_overlay(&canvas, true);
        let rectangles = Rc::new(Self {
            scroller: scroller.clone(),
            selection: selection.clone(),
            model: model.clone(),
            canvas,
            shape,
            made: RefCell::default(),
            active: RefCell::default(),
            frames: RefCell::default(),
            ended: RefCell::default(),
        });
        rectangles.take_presses();
        (rectangles, overlay)
    }

    /// What the release does besides ending the rectangle (`SelectionEnded`: the list takes the keyboard).
    pub fn on_ended(&self, ended: impl Fn() + 'static) {
        self.ended.replace(Some(Box::new(ended)));
    }

    /// A layout made `widget` (a row's Name cell, a tile) for `list_item`.
    pub fn made(&self, widget: &gtk::Widget, list_item: &gtk::ListItem) {
        let mut made = self.made.borrow_mut();
        made.retain(|(widget, item)| widget.upgrade().is_some() && item.upgrade().is_some());
        made.push((widget.downgrade(), list_item.downgrade()));
    }

    /// The row's Name cell or the tile showing the item at `uri`, and its list item, if the list has made one.
    pub fn cell_of(&self, uri: &str) -> Option<(gtk::Widget, gtk::ListItem)> {
        self.made.borrow().iter().find_map(|(widget, list_item)| {
            let (widget, list_item) = (widget.upgrade()?, list_item.upgrade()?);
            let shows = list_item.item().as_ref().and_then(item_of).is_some_and(|item| item.uri == uri);
            (shows && widget.is_mapped()).then_some((widget, list_item))
        })
    }

    fn take_presses(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::builder().button(gtk::gdk::BUTTON_PRIMARY).build();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            let Some(rectangles) = weak.upgrade() else { return };
            if rectangles.on_empty_space(x, y) && !by_touch(gesture) {
                gesture.set_state(gtk::EventSequenceState::Claimed); // Files' CapturePointer
                let keys = gesture.current_event_state();
                rectangles.pressed(
                    (x, y),
                    keys.contains(gtk::gdk::ModifierType::CONTROL_MASK),
                    keys.contains(gtk::gdk::ModifierType::SHIFT_MASK),
                );
            } else {
                gesture.set_state(gtk::EventSequenceState::Denied); // an item's own press: its drag, its click
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |gesture, dx, dy| {
            if let (Some(rectangles), Some((x, y))) = (weak.upgrade(), gesture.start_point()) {
                rectangles.moved((x + dx, y + dy));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(rectangles) = weak.upgrade() {
                rectangles.released();
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_cancel(move |_, _| {
            if let Some(rectangles) = weak.upgrade() {
                rectangles.released(); // PointerCaptureLost and PointerCanceled end it as a release does
            }
        });
        self.scroller.add_controller(drag);
    }

    /// While a rectangle is drawn, the items the list makes as it scrolls are taken once each frame is laid out and
    /// drawn. Files takes them a second after the view changed (`ScrollViewer_ViewChanged`'s debounce), from a list
    /// that keeps two views' worth of items made on each side of the one shown (`ItemsStackPanel` and `ItemsWrapGrid`,
    /// `CacheLength` 4 by default; Files' layouts leave it so), so every item scrolled past is still there to take.
    /// GTK's lists keep only a few items beyond the view and give their rows to the items scrolling in, so items
    /// scrolled past between two such takes would never be known, and never selected: taken each frame, every item
    /// the rectangle passes is known, as in Files.
    fn follow_frames(self: &Rc<Self>) {
        let Some(clock) = self.scroller.frame_clock() else { return };
        let weak = Rc::downgrade(self);
        let id = clock.connect_after_paint(move |_| {
            if let Some(rectangles) = weak.upgrade() {
                rectangles.learn();
            }
        });
        self.frames.replace(Some((clock, id)));
    }

    /// Whether `(x, y)` of the scroller is the list's empty space: not an item, the header or a scroll bar.
    fn on_empty_space(&self, x: f64, y: f64) -> bool {
        self.scroller
            .pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|picked| EMPTY_SPACE.contains(&picked.css_name().as_str()))
    }

    fn offset(&self) -> f64 {
        self.scroller.vadjustment().value()
    }

    /// The URIs of the items selected.
    fn selected(&self) -> HashSet<String> {
        let set = self.selection.selection();
        let mut found = HashSet::new();
        if let Some((iter, first)) = gtk::BitsetIter::init_first(&set) {
            for position in std::iter::once(first).chain(iter) {
                found.extend(self.model.get(position).map(|item| item.uri.clone()));
            }
        }
        found
    }

    /// Select exactly `wanted`, where `now` is selected: only the items that differ are changed, in one go.
    fn select(&self, now: &HashSet<String>, wanted: &HashSet<String>) {
        let changed: Vec<&String> = now.symmetric_difference(wanted).collect();
        if changed.is_empty() {
            return;
        }
        let all = self.model.all();
        let places: HashMap<&str, u32> = all
            .iter()
            .enumerate()
            .filter_map(|(at, item)| u32::try_from(at).ok().map(|at| (item.uri.as_str(), at)))
            .collect();
        let (selected, mask) = (gtk::Bitset::new_empty(), gtk::Bitset::new_empty());
        for uri in changed {
            if let Some(at) = places.get(uri.as_str()) {
                mask.add(*at);
                if wanted.contains(uri) {
                    selected.add(*at);
                }
            }
        }
        self.selection.set_selection(&selected, &mask);
    }

    /// Take where the items the list has made are (`FetchItemsPosition`): their boxes in the list's content.
    fn learn(&self) {
        let offset = self.offset();
        let mut found = Vec::new();
        for (widget, list_item) in self.made.borrow().iter() {
            let (Some(widget), Some(list_item)) = (widget.upgrade(), list_item.upgrade()) else { continue };
            let Some(item) = list_item.item().as_ref().and_then(item_of) else { continue };
            let whole = crate::dnd::whole_item(&widget); // the row or tile: Files' ListViewItem or GridViewItem
            if !whole.is_mapped() {
                continue; // the other layout's, or not shown
            }
            if let Some(bounds) = whole.compute_bounds(&self.scroller) {
                let (x, y) = (f64::from(bounds.x()), f64::from(bounds.y()) + offset);
                found.push((
                    item.uri.clone(),
                    Rect::truncated(x, y, f64::from(bounds.width()), f64::from(bounds.height())),
                ));
            }
        }
        if let Some(active) = self.active.borrow_mut().as_mut() {
            active.learn(found);
        }
    }

    /// `RectangleSelection_PointerPressed`.
    fn pressed(self: &Rc<Self>, at: (f64, f64), control: bool, shift: bool) {
        let before = self.selected();
        let mut selected = before.clone();
        self.active.replace(Some(Selection::press(at, self.offset(), &mut selected, control, shift)));
        self.learn();
        self.follow_frames();
        self.select(&before, &selected);
    }

    /// `RectangleSelection_PointerMoved`.
    fn moved(&self, at: (f64, f64)) {
        let offset = self.offset();
        let size = (f64::from(self.scroller.width()), f64::from(self.scroller.height()));
        let before = self.selected();
        let mut selected = before.clone();
        let moved = match self.active.borrow_mut().as_mut() {
            Some(active) => active.moved(at, offset, size, &mut selected),
            None => return,
        };
        let Some(moved) = moved else { return };
        self.draw(moved.drawn);
        self.select(&before, &selected);
        if moved.scroll != 0.0 {
            self.scroller.vadjustment().set_value(offset + moved.scroll);
        }
    }

    fn draw(&self, drawn: Drawn) {
        let shown = drawn.width >= 1.0 && drawn.height >= 1.0; // WinUI draws no Rectangle 0 wide or high
        self.shape.set_visible(shown);
        if shown {
            self.canvas.move_(&self.shape, drawn.left, drawn.top);
            #[allow(clippy::cast_possible_truncation)] // a size within the list, in pixels
            self.shape.set_size_request(drawn.width as i32, drawn.height as i32);
        }
    }

    /// `RectangleSelection_PointerReleased`: the rectangle goes, the list takes the keyboard.
    fn released(&self) {
        self.shape.set_visible(false);
        if let Some((clock, id)) = self.frames.take() {
            clock.disconnect(id);
        }
        if self.active.take().is_some()
            && let Some(ended) = self.ended.borrow().as_ref()
        {
            ended();
        }
    }
}

/// Whether `gesture`'s press is a finger's (Files' rectangle is the mouse's and pen's only).
fn by_touch(gesture: &gtk::GestureDrag) -> bool {
    gesture.current_event_device().is_some_and(|device| device.source() == gtk::gdk::InputSource::Touchscreen)
}
