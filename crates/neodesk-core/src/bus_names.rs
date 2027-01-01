// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Names on a bus: own one, or follow whether somebody has it, for as long as the value lives.
//!
//! When the bus itself goes away, GIO says that the name is gone without a connection to go with it. The `gio` crate's
//! `bus_own_name_on_connection` and `bus_watch_name_on_connection` insist on one there, and the program aborted with a
//! core dump (#455). These take it for what it is.

#![allow(unsafe_code)] // the C functions behind the two above, and their counterparts; see the comment at each

use gio::DBusConnection;
use glib::translate::{IntoGlib, ToGlibPtr};

/// A name this program has, or is in line for, until this is dropped.
#[derive(Debug)]
#[must_use = "the name is given back when this is dropped"]
pub struct OwnedName(u32);

impl OwnedName {
    /// Ask for `name` on `connection`.
    pub fn new(connection: &DBusConnection, name: &str, flags: gio::BusNameOwnerFlags) -> Self {
        // SAFETY: both pointers live for the call, which copies the name and takes its own reference to the connection.
        // It takes "no closure" for both callbacks.
        Self(unsafe {
            gio::ffi::g_bus_own_name_on_connection_with_closures(
                connection.to_glib_none().0,
                name.to_glib_none().0,
                flags.into_glib(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        })
    }
}

impl Drop for OwnedName {
    fn drop(&mut self) {
        // SAFETY: the number came from the call above, and is given back once.
        unsafe { gio::ffi::g_bus_unown_name(self.0) }
    }
}

/// Somebody's name that is followed until this is dropped.
#[derive(Debug)]
#[must_use = "the name is not followed anymore when this is dropped"]
pub struct WatchedName(u32);

impl WatchedName {
    /// Follow `name` on `connection`. `appeared` gets the connection and the unique name of the one who has it, now and
    /// each time somebody takes it. `vanished` runs when nobody has it (anymore), or the bus is gone.
    pub fn new(
        connection: &DBusConnection,
        name: &str,
        appeared: impl Fn(&DBusConnection, &str) + 'static,
        vanished: impl Fn() + 'static,
    ) -> Self {
        let appeared = glib::Closure::new_local(move |args| {
            if let (Ok(Some(connection)), Ok(owner)) = (args[0].get::<Option<DBusConnection>>(), args[2].get::<&str>())
            {
                appeared(&connection, owner);
            }
            None
        });
        let vanished = glib::Closure::new_local(move |_| {
            vanished();
            None
        });
        // SAFETY: all pointers live for the call, which copies the name and takes its own references to the rest. The
        // closures are called on this thread, whose main context the call remembers.
        Self(unsafe {
            gio::ffi::g_bus_watch_name_on_connection_with_closures(
                connection.to_glib_none().0,
                name.to_glib_none().0,
                gio::BusNameWatcherFlags::NONE.into_glib(),
                appeared.to_glib_none().0,
                vanished.to_glib_none().0,
            )
        })
    }
}

impl Drop for WatchedName {
    fn drop(&mut self) {
        // SAFETY: the number came from the call above, and is given back once.
        unsafe { gio::ffi::g_bus_unwatch_name(self.0) }
    }
}
