// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The light list model behind Details and Grid (VIEW-01, VIEW-05; reports/files-spike-columnview.md): the items in
//! a Rust `Vec`, sorted in Rust with Files' order, a `GObject` made only for a row GTK asks for. A folder's items
//! arrive in chunks; each chunk is merged in and the view told what changed, so the first screen shows before a
//! large folder is complete.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::subclass::prelude::*;
use gtk::{gio, glib, prelude::*};
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::sorting::{self, SortSettings};

mod imp {
    use super::{Item, Rc, RefCell, SortSettings};
    use gtk::subclass::prelude::*;
    use gtk::{gio, glib, prelude::*};
    use neodesk_explorer_core::options::{SortDirection, SortOption};

    pub struct ItemModel {
        pub(super) items: RefCell<Vec<Rc<Item>>>,
        pub(super) sort: RefCell<SortSettings>,
    }

    impl Default for ItemModel {
        fn default() -> Self {
            Self {
                items: RefCell::default(),
                sort: RefCell::new(SortSettings {
                    option: SortOption::Name,
                    direction: SortDirection::Ascending,
                    alongside: false,
                    files_first: false,
                }),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ItemModel {
        const NAME: &'static str = "NeodeskExplorerItemModel";
        type Type = super::ItemModel;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for ItemModel {}

    impl ListModelImpl for ItemModel {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            u32::try_from(self.items.borrow().len()).unwrap_or(u32::MAX)
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let items = self.items.borrow();
            let item = items.get(usize::try_from(position).ok()?)?;
            Some(glib::BoxedAnyObject::new(Rc::clone(item)).upcast())
        }
    }
}

glib::wrapper! {
    /// A folder's items, sorted (see the module).
    pub struct ItemModel(ObjectSubclass<imp::ItemModel>) @implements gio::ListModel;
}

impl Default for ItemModel {
    fn default() -> Self {
        glib::Object::new()
    }
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// The item a row object carries.
#[must_use]
pub fn item_of(object: &glib::Object) -> Option<Rc<Item>> {
    let boxed = object.downcast_ref::<glib::BoxedAnyObject>()?;
    let item = boxed.try_borrow::<Rc<Item>>().ok()?;
    Some(Rc::clone(&item))
}

impl ItemModel {
    /// How it is sorted.
    #[must_use]
    pub fn sort_settings(&self) -> SortSettings {
        *self.imp().sort.borrow()
    }

    fn sorted(&self, items: Vec<Rc<Item>>) -> Vec<Rc<Item>> {
        let order = sorting::order(&items, self.sort_settings());
        let mut slots: Vec<Option<Rc<Item>>> = items.into_iter().map(Some).collect();
        order.into_iter().filter_map(|i| slots.get_mut(i).and_then(Option::take)).collect()
    }

    /// Replace everything.
    pub fn set(&self, items: Vec<Rc<Item>>) {
        let sorted = self.sorted(items);
        let removed = self.imp().items.replace(sorted).len();
        let added = self.imp().items.borrow().len();
        self.items_changed(0, to_u32(removed), to_u32(added));
    }

    /// Add a chunk of a listing (the whole is sorted again: keys are computed once per item, so it is cheap).
    pub fn extend(&self, chunk: Vec<Rc<Item>>) {
        if chunk.is_empty() {
            return;
        }
        let mut all = self.imp().items.borrow().clone();
        all.extend(chunk);
        self.set(all);
    }

    /// Sort again with `settings`.
    pub fn resort(&self, settings: SortSettings) {
        self.imp().sort.replace(settings);
        let all = self.imp().items.borrow().clone();
        self.set(all);
    }

    /// Add or update one item (a monitor's event), keeping the order; returns its position.
    pub fn upsert(&self, item: Rc<Item>) -> u32 {
        if let Some(at) = self.position_of(&item.uri) {
            let uri = item.uri.clone();
            self.imp().items.borrow_mut()[usize::try_from(at).unwrap_or(0)] = item;
            self.items_changed(at, 1, 1);
            // a changed name or date may move it: sort again only if it is out of place
            let all = self.imp().items.borrow().clone();
            let again = self.sorted(all.clone());
            if again.iter().zip(&all).any(|(a, b)| !Rc::ptr_eq(a, b)) {
                self.set(again);
            }
            return self.position_of(&uri).unwrap_or(at);
        }
        let mut all = self.imp().items.borrow().clone();
        let uri = item.uri.clone();
        all.push(item);
        let sorted = self.sorted(all);
        let at = sorted.iter().position(|i| i.uri == uri).unwrap_or(0);
        self.imp().items.replace(sorted);
        self.items_changed(to_u32(at), 0, 1);
        to_u32(at)
    }

    /// Apply a batch of a monitor's changes at once (one sort, however many: a paste of thousands of files):
    /// `upserts` added or replaced by URI, the items at `removals` taken out.
    pub fn apply(&self, upserts: Vec<Rc<Item>>, removals: &[String]) {
        if upserts.is_empty() && removals.is_empty() {
            return;
        }
        let replaced: std::collections::HashSet<&str> =
            upserts.iter().map(|i| i.uri.as_str()).chain(removals.iter().map(String::as_str)).collect();
        let mut all: Vec<Rc<Item>> =
            self.imp().items.borrow().iter().filter(|i| !replaced.contains(i.uri.as_str())).cloned().collect();
        all.extend(upserts);
        self.set(all);
    }

    /// Remove the item at `uri` (a monitor's event).
    pub fn remove_uri(&self, uri: &str) {
        if let Some(at) = self.position_of(uri) {
            self.imp().items.borrow_mut().remove(usize::try_from(at).unwrap_or(0));
            self.items_changed(at, 1, 0);
        }
    }

    /// Where the item at `uri` is.
    #[must_use]
    pub fn position_of(&self, uri: &str) -> Option<u32> {
        self.imp().items.borrow().iter().position(|i| i.uri == uri).map(to_u32)
    }

    /// The item at `position`.
    #[must_use]
    pub fn get(&self, position: u32) -> Option<Rc<Item>> {
        self.imp().items.borrow().get(usize::try_from(position).ok()?).cloned()
    }

    /// Every item, in order.
    #[must_use]
    pub fn all(&self) -> Vec<Rc<Item>> {
        self.imp().items.borrow().clone()
    }

    /// How many items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.imp().items.borrow().len()
    }

    /// Tell the view to draw the row at `position` again (to show or end renaming in place).
    pub fn refresh(&self, position: u32) {
        if self.get(position).is_some() {
            self.items_changed(position, 1, 1);
        }
    }
}
