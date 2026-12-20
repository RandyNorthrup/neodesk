// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The objects an object manager holds, in its own order (`wp_object_manager_new_iterator` and
//! `wp_iterator_next`), written by hand: gir cannot generate `wp_iterator_next`'s `GValue` out parameter.

use glib::translate::*;

use crate::{ObjectManager, ffi};

impl ObjectManager {
    /// Every object the manager holds now, in the order its iterator gives them (as the Python bar's
    /// `new_iterator().foreach` saw them).
    pub fn objects(&self) -> Vec<glib::Object> {
        let mut found = Vec::new();
        unsafe {
            let iterator = ffi::wp_object_manager_new_iterator(self.to_glib_none().0);
            if iterator.is_null() {
                return found;
            }
            let mut item = glib::Value::uninitialized();
            while from_glib(ffi::wp_iterator_next(iterator, item.to_glib_none_mut().0)) {
                if let Ok(object) = item.get::<glib::Object>() {
                    found.push(object);
                }
                glib::gobject_ffi::g_value_unset(item.to_glib_none_mut().0);
            }
            ffi::wp_iterator_unref(iterator);
        }
        found
    }
}
