// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `wp_core_new` and `wp_core_load_component`, written by hand: gir leaves them out because each takes a type the
//! bar never uses (`WpConf`, `WpSpaJson`), always NULL here.

use std::boxed::Box as Box_;
use std::ptr;

use glib::prelude::*;
use glib::translate::*;

use crate::{Core, Properties, ffi};

impl Core {
    /// A connection to PipeWire (not yet connected) on the thread's default main context, with no configuration
    /// file of its own and the given client properties (`wp_core_new (NULL, NULL, properties)`).
    #[doc(alias = "wp_core_new")]
    pub fn new(properties: Option<Properties>) -> Core {
        unsafe { from_glib_full(ffi::wp_core_new(ptr::null_mut(), ptr::null_mut(), properties.into_glib_ptr())) }
    }

    /// Load a component (a WirePlumber module) without arguments; `callback` gets the outcome on this thread's
    /// main context (`wp_core_load_component (core, component, type, NULL, NULL, NULL, callback, data)`).
    #[doc(alias = "wp_core_load_component")]
    pub fn load_component<P: FnOnce(Result<(), glib::Error>) + 'static>(
        &self,
        component: &str,
        type_: &str,
        callback: P,
    ) {
        let user_data: Box_<glib::thread_guard::ThreadGuard<P>> =
            Box_::new(glib::thread_guard::ThreadGuard::new(callback));
        unsafe extern "C" fn trampoline<P: FnOnce(Result<(), glib::Error>) + 'static>(
            source_object: *mut glib::gobject_ffi::GObject,
            res: *mut gio::ffi::GAsyncResult,
            user_data: glib::ffi::gpointer,
        ) {
            unsafe {
                let mut error = ptr::null_mut();
                ffi::wp_core_load_component_finish(source_object as *mut _, res, &mut error);
                let result = if error.is_null() { Ok(()) } else { Err(from_glib_full(error)) };
                let callback: Box_<glib::thread_guard::ThreadGuard<P>> = Box_::from_raw(user_data as *mut _);
                (callback.into_inner())(result);
            }
        }
        unsafe {
            ffi::wp_core_load_component(
                self.to_glib_none().0,
                component.to_glib_none().0,
                type_.to_glib_none().0,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                Some(trampoline::<P>),
                Box_::into_raw(user_data) as *mut _,
            );
        }
    }
}

impl Default for Core {
    fn default() -> Self {
        Self::new(None)
    }
}
