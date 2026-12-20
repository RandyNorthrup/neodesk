// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Safe Rust bindings for `gtk4-session-lock.h` (provided by `libgtk4-layer-shell.so`).
//!
//! Wraps the 6 C functions of `GtkSessionLockInstance` over Wayland's `ext-session-lock-v1` protocol using
//! GObject reference counting and standard GLib signal connections.

use glib::prelude::*;
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk::gdk;
use gtk4_layer_shell_sys as _; // ensures libgtk4-layer-shell is linked

unsafe extern "C" {
    fn gtk_session_lock_is_supported() -> glib::ffi::gboolean;
    fn gtk_session_lock_instance_new() -> *mut glib::gobject_ffi::GObject;
    fn gtk_session_lock_instance_lock(instance: *mut glib::gobject_ffi::GObject) -> glib::ffi::gboolean;
    fn gtk_session_lock_instance_unlock(instance: *mut glib::gobject_ffi::GObject);
    fn gtk_session_lock_instance_is_locked(instance: *mut glib::gobject_ffi::GObject) -> glib::ffi::gboolean;
    fn gtk_session_lock_instance_assign_window_to_monitor(
        instance: *mut glib::gobject_ffi::GObject,
        window: *mut gtk::ffi::GtkWindow,
        monitor: *mut gdk::ffi::GdkMonitor,
    );
}

/// Returns `true` when running on Wayland and the compositor advertises `ext-session-lock-v1`.
#[must_use]
pub fn is_supported() -> bool {
    // SAFETY: C function takes no pointers and returns a gboolean (GTK must be initialized).
    unsafe { gtk_session_lock_is_supported() != 0 }
}

/// Safe wrapper around `GtkSessionLockInstance` (a `GObject` controlling an `ext-session-lock-v1` lock).
#[derive(Clone, Debug)]
pub struct SessionLockInstance {
    object: glib::Object,
}

impl SessionLockInstance {
    /// Allocate a new `GtkSessionLockInstance`.
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: `gtk_session_lock_instance_new` returns a newly-allocated owned GObject reference.
        let object = unsafe { glib::Object::from_glib_full(gtk_session_lock_instance_new()) };
        Self { object }
    }

    /// Begin acquiring the compositor session lock.
    #[must_use]
    pub fn lock(&self) -> bool {
        let ptr = self.object.as_ptr();
        // SAFETY: `ptr` is a valid `GtkSessionLockInstance` GObject alive for `&self`.
        unsafe { gtk_session_lock_instance_lock(ptr) != 0 }
    }

    /// Release the compositor session lock and unmap/destroy assigned lock windows.
    pub fn unlock(&self) {
        let ptr = self.object.as_ptr();
        // SAFETY: `ptr` is a valid `GtkSessionLockInstance` GObject alive for `&self`.
        unsafe { gtk_session_lock_instance_unlock(ptr) }
    }

    /// Whether this instance currently holds an active session lock.
    #[must_use]
    pub fn is_locked(&self) -> bool {
        let ptr = self.object.as_ptr();
        // SAFETY: `ptr` is a valid `GtkSessionLockInstance` GObject alive for `&self`.
        unsafe { gtk_session_lock_instance_is_locked(ptr) != 0 }
    }

    /// Assign an unrealized `window` as the lock surface covering `monitor`.
    pub fn assign_window_to_monitor(&self, window: &impl IsA<gtk::Window>, monitor: &gdk::Monitor) {
        let instance_ptr = self.object.as_ptr();
        let window_ptr: *mut gtk::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        let monitor_ptr: *mut gdk::ffi::GdkMonitor = monitor.to_glib_none().0;
        // SAFETY: All three pointers are valid GObjects alive for the duration of the call.
        unsafe { gtk_session_lock_instance_assign_window_to_monitor(instance_ptr, window_ptr, monitor_ptr) }
    }

    /// Connect to the `monitor` signal emitted for every current and newly hot-plugged monitor while locked.
    pub fn connect_monitor<F: Fn(&gdk::Monitor) + 'static>(&self, callback: F) -> glib::SignalHandlerId {
        self.object.connect_local("monitor", false, move |values| {
            if let Ok(monitor) = values[1].get::<gdk::Monitor>() {
                callback(&monitor);
            }
            None
        })
    }

    /// Connect to the `locked` signal emitted once the compositor confirms the session is locked.
    pub fn connect_locked<F: Fn() + 'static>(&self, callback: F) -> glib::SignalHandlerId {
        self.object.connect_local("locked", false, move |_| {
            callback();
            None
        })
    }

    /// Connect to the `failed` signal emitted if the session lock could not be acquired.
    pub fn connect_failed<F: Fn() + 'static>(&self, callback: F) -> glib::SignalHandlerId {
        self.object.connect_local("failed", false, move |_| {
            callback();
            None
        })
    }

    /// Connect to the `unlocked` signal emitted when the session unlocks.
    pub fn connect_unlocked<F: Fn() + 'static>(&self, callback: F) -> glib::SignalHandlerId {
        self.object.connect_local("unlocked", false, move |_| {
            callback();
            None
        })
    }
}

impl Default for SessionLockInstance {
    fn default() -> Self {
        Self::new()
    }
}
