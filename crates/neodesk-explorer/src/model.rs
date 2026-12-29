// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The light list model behind Details and Grid (VIEW-01, VIEW-05; reports/files-spike-columnview.md): the items in
//! a Rust `Vec`, sorted in Rust with Files' order, a `GObject` made only for a row GTK asks for and then kept while
//! the item is listed. A folder's items arrive in chunks; each chunk is merged in and the view told what changed, so
//! the first screen shows before a large folder is complete.
//!
//! Keeping each item's object matters: when items move (a chunk merged in, a sort), GTK finds the rows it already
//! made by their objects and moves them. With a new object on each ask it made every row again, each one announced
//! to screen readers, and a 10 000-item folder in Grid took minutes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::subclass::prelude::*;
use gtk::{gio, glib, prelude::*};
use neodesk_explorer_core::item::Item;
use neodesk_explorer_core::sorting::{self, SortSettings};

/// A predicate deciding whether a listed item is shown by [`ItemModel`].
pub type FilterFn = Rc<dyn Fn(&Item) -> bool>;

mod imp {
    use super::{FilterFn, HashMap, Item, Rc, RefCell, SortSettings};
    use gtk::subclass::prelude::*;
    use gtk::{gio, glib, prelude::*};
    use neodesk_explorer_core::options::{SortDirection, SortOption};

    pub struct ItemModel {
        pub(super) items: RefCell<Vec<Rc<Item>>>,
        /// All listed items while a filter is installed, so switching filters never re-reads disk.
        pub(super) unfiltered: RefCell<Vec<Rc<Item>>>,
        pub(super) filter: RefCell<Option<FilterFn>>,
        /// The object given to GTK for each listed item, by the item's address (the object holds the item, so the
        /// address is not reused while it is here).
        pub(super) objects: RefCell<HashMap<*const Item, glib::Object>>,
        pub(super) sort: RefCell<SortSettings>,
    }

    impl Default for ItemModel {
        fn default() -> Self {
            Self {
                items: RefCell::default(),
                unfiltered: RefCell::default(),
                filter: RefCell::default(),
                objects: RefCell::default(),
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
            let mut objects = self.objects.borrow_mut();
            let object =
                objects.entry(Rc::as_ptr(item)).or_insert_with(|| glib::BoxedAnyObject::new(Rc::clone(item)).upcast());
            Some(object.clone())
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

    fn filtered(&self, items: Vec<Rc<Item>>) -> Vec<Rc<Item>> {
        let filter = self.imp().filter.borrow();
        let Some(predicate) = filter.as_ref() else {
            return items;
        };
        items.into_iter().filter(|item| predicate(item)).collect()
    }

    /// Install or clear a live filter predicate (used by the File Chooser portal).
    pub fn set_filter(&self, filter: Option<FilterFn>) {
        let had = self.imp().filter.borrow().is_some();
        let source = if had {
            self.imp().unfiltered.borrow().clone()
        } else {
            let current = self.imp().items.borrow().clone();
            if filter.is_some() {
                self.imp().unfiltered.replace(current.clone());
            }
            current
        };
        self.imp().filter.replace(filter);
        if self.imp().filter.borrow().is_none() {
            self.imp().unfiltered.borrow_mut().clear();
        }
        let sorted = self.sorted(self.filtered(source));
        self.replace(sorted);
    }

    /// Replace everything.
    pub fn set(&self, items: Vec<Rc<Item>>) {
        let visible = if self.imp().filter.borrow().is_some() {
            self.imp().unfiltered.replace(items.clone());
            self.filtered(items)
        } else {
            items
        };
        let sorted = self.sorted(visible);
        self.replace(sorted);
    }

    /// Put `new` in place of the items, announcing only the span between what stayed at the start and at the end,
    /// and forgetting the objects of items no longer listed.
    fn replace(&self, new: Vec<Rc<Item>>) {
        let old = self.imp().items.replace(new);
        let new = self.imp().items.borrow();
        let prefix = old.iter().zip(new.iter()).take_while(|(a, b)| Rc::ptr_eq(a, b)).count();
        let suffix =
            old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| Rc::ptr_eq(a, b)).count();
        let (removed, added) = (old.len() - prefix - suffix, new.len() - prefix - suffix);
        let listed: HashSet<*const Item> = new.iter().map(Rc::as_ptr).collect();
        drop(new);
        self.imp().objects.borrow_mut().retain(|item, _| listed.contains(item));
        if removed > 0 || added > 0 {
            self.items_changed(to_u32(prefix), to_u32(removed), to_u32(added));
        }
    }

    /// Add a chunk of a listing (the whole is sorted again: keys are computed once per item, so it is cheap). An item
    /// shown before its listing arrived (just made here) stays the one it is.
    pub fn extend(&self, chunk: Vec<Rc<Item>>) {
        self.apply(chunk, &[]);
    }

    /// Sort again with `settings`.
    pub fn resort(&self, settings: SortSettings) {
        self.imp().sort.replace(settings);
        let all = if self.imp().filter.borrow().is_some() {
            self.imp().unfiltered.borrow().clone()
        } else {
            self.imp().items.borrow().clone()
        };
        self.set(all);
    }

    /// Add or update one item (a monitor's event), keeping the order; returns its position.
    pub fn upsert(&self, item: Rc<Item>) -> u32 {
        if self.imp().filter.borrow().is_some() {
            let uri = item.uri.clone();
            let mut all = self.imp().unfiltered.borrow().clone();
            if let Some(slot) = all.iter_mut().find(|existing| existing.uri == uri) {
                *slot = item;
            } else {
                all.push(item);
            }
            self.set(all);
            return self.position_of(&uri).unwrap_or(0);
        }
        if let Some(at) = self.position_of(&item.uri) {
            let uri = item.uri.clone();
            let old = std::mem::replace(&mut self.imp().items.borrow_mut()[usize::try_from(at).unwrap_or(0)], item);
            self.imp().objects.borrow_mut().remove(&Rc::as_ptr(&old));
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
        self.items_changed(to_u32(at), 0, 1); // the others kept their places and objects
        to_u32(at)
    }

    /// Apply a batch of a monitor's changes at once (one sort, however many: a paste of thousands of files):
    /// `upserts` added or replaced by URI, the items at `removals` taken out. Only the span that changed is
    /// announced, and an item reported again unchanged stays as it is: rows outside it keep their widgets (a name
    /// being edited in place is not ended by another item's change).
    pub fn apply(&self, upserts: Vec<Rc<Item>>, removals: &[String]) {
        if self.imp().filter.borrow().is_some() {
            let old: Vec<Rc<Item>> = self.imp().unfiltered.borrow().clone();
            let at: HashMap<&str, &Rc<Item>> = old.iter().map(|i| (i.uri.as_str(), i)).collect();
            let upserts: Vec<Rc<Item>> =
                upserts.into_iter().filter(|i| at.get(i.uri.as_str()).is_none_or(|o| ***o != **i)).collect();
            let removals: Vec<&str> = removals.iter().map(String::as_str).filter(|u| at.contains_key(u)).collect();
            if upserts.is_empty() && removals.is_empty() {
                return;
            }
            let replaced: HashSet<&str> =
                upserts.iter().map(|i| i.uri.as_str()).chain(removals.iter().copied()).collect();
            let mut all: Vec<Rc<Item>> = old.iter().filter(|i| !replaced.contains(i.uri.as_str())).cloned().collect();
            all.extend(upserts);
            self.set(all);
            return;
        }
        let old: Vec<Rc<Item>> = self.imp().items.borrow().clone();
        let at: HashMap<&str, &Rc<Item>> = old.iter().map(|i| (i.uri.as_str(), i)).collect();
        let upserts: Vec<Rc<Item>> =
            upserts.into_iter().filter(|i| at.get(i.uri.as_str()).is_none_or(|o| ***o != **i)).collect();
        let removals: Vec<&str> = removals.iter().map(String::as_str).filter(|u| at.contains_key(u)).collect();
        if upserts.is_empty() && removals.is_empty() {
            return;
        }
        let replaced: HashSet<&str> = upserts.iter().map(|i| i.uri.as_str()).chain(removals.iter().copied()).collect();
        let mut all: Vec<Rc<Item>> = old.iter().filter(|i| !replaced.contains(i.uri.as_str())).cloned().collect();
        all.extend(upserts);
        let new = self.sorted(all);
        self.replace(new);
    }

    /// Remove the item at `uri` (a monitor's event).
    pub fn remove_uri(&self, uri: &str) {
        if self.imp().filter.borrow().is_some() {
            self.imp().unfiltered.borrow_mut().retain(|i| i.uri != uri);
        }
        if let Some(at) = self.position_of(uri) {
            let old = self.imp().items.borrow_mut().remove(usize::try_from(at).unwrap_or(0));
            self.imp().objects.borrow_mut().remove(&Rc::as_ptr(&old));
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
        if let Some(item) = self.get(position) {
            // a new object: with the same one GTK would keep the row as it is
            self.imp().objects.borrow_mut().remove(&Rc::as_ptr(&item));
            self.items_changed(position, 1, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gtk::{gio, prelude::*};
    use neodesk_explorer_core::item::Item;
    use neodesk_explorer_core::listing;

    use super::ItemModel;

    fn listed(folder: &std::path::Path, name: &str) -> Rc<Item> {
        let path = folder.join(name);
        if !path.exists() {
            std::fs::write(&path, name).expect("a file in the scratch folder");
        }
        Rc::new(listing::item_at(&gio::File::for_path(&path)).expect("listed"))
    }

    fn names(model: &ItemModel) -> Vec<String> {
        (0..model.n_items()).filter_map(|i| model.get(i)).map(|i| i.name.clone()).collect()
    }

    #[test]
    fn a_batch_announces_only_what_changed_and_keeps_items_reported_again_unchanged() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let model = ItemModel::default();
        model.set(["a", "b", "c", "d", "e"].iter().map(|n| listed(folder.path(), n)).collect());
        let b = model.get(1).expect("b");
        let changes: Rc<RefCell<Vec<(u32, u32, u32)>>> = Rc::default();
        let seen = Rc::clone(&changes);
        model.connect_items_changed(move |_, at, removed, added| seen.borrow_mut().push((at, removed, added)));

        // "b" reported again as it is, "c" taken out, "cc" added: a, b, d and e keep their rows
        let c = model.get(2).expect("c").uri.clone();
        model.apply(vec![listed(folder.path(), "b"), listed(folder.path(), "cc")], &[c]);
        assert_eq!(names(&model), ["a", "b", "cc", "d", "e"]);
        assert_eq!(*changes.borrow(), [(2, 1, 1)]);
        assert!(Rc::ptr_eq(&b, &model.get(1).expect("b")), "the unchanged item is the same one");

        // a row's object is kept while its item is listed, a refreshed row's is new
        let object = model.item(3).expect("d's object");
        assert_eq!(model.item(3).expect("d's object again"), object);
        model.extend(vec![listed(folder.path(), "0")]);
        assert_eq!(model.item(4).expect("d moved down"), object, "a moved row keeps its object");
        model.refresh(4);
        assert_ne!(model.item(4).expect("d"), object);
        changes.borrow_mut().clear();

        // nothing new: nothing announced
        model.apply(vec![listed(folder.path(), "d")], &["file:///not/listed".to_owned()]);
        assert!(changes.borrow().is_empty());
    }

    #[test]
    fn an_item_shown_before_its_listing_arrives_is_listed_once() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let model = ItemModel::default();
        // extracting an archive lists the folder again and shows what it made at once
        model.upsert(listed(folder.path(), "made"));
        let made = model.get(0).expect("made");
        model.extend(vec![listed(folder.path(), "a"), listed(folder.path(), "made"), listed(folder.path(), "z")]);
        assert_eq!(names(&model), ["a", "made", "z"]);
        assert!(Rc::ptr_eq(&made, &model.get(1).expect("made")), "the unchanged item is the same one");

        // changed since: what the listing read counts
        std::fs::write(folder.path().join("made"), "a longer text").expect("written again");
        model.extend(vec![listed(folder.path(), "made")]);
        assert_eq!(names(&model), ["a", "made", "z"]);
        assert_eq!(model.get(1).expect("made").size, 13);

        // the same with a filter
        model.set_filter(Some(Rc::new(|item: &Item| item.name != "z")));
        model.extend(vec![listed(folder.path(), "a"), listed(folder.path(), "b")]);
        assert_eq!(names(&model), ["a", "b", "made"]);
        model.set_filter(None);
        assert_eq!(names(&model), ["a", "b", "made", "z"]);
    }

    #[test]
    fn switching_filters_updates_visible_items_without_dropping_unfiltered_entries() {
        let folder = tempfile::tempdir().expect("scratch folder");
        let model = ItemModel::default();
        model.set(["notes.txt", "photo.png", "report.pdf"].iter().map(|n| listed(folder.path(), n)).collect());
        assert_eq!(names(&model), ["notes.txt", "photo.png", "report.pdf"]);

        let has_ext = |item: &Item, ext: &str| {
            std::path::Path::new(&item.name).extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
        };
        model.set_filter(Some(Rc::new(move |item| has_ext(item, "png"))));
        assert_eq!(names(&model), ["photo.png"]);

        model.set_filter(Some(Rc::new(move |item| has_ext(item, "txt") || has_ext(item, "pdf"))));
        assert_eq!(names(&model), ["notes.txt", "report.pdf"]);

        model.set_filter(None);
        assert_eq!(names(&model), ["notes.txt", "photo.png", "report.pdf"]);
    }
}
