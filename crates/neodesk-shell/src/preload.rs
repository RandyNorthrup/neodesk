// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Start-up work done beside the main thread, so the main loop runs (and keys are served) sooner.
//!
//! Measured on the owner's setup (perf, CPU time on the main thread before it served its first key): GTK's
//! application start-up looked an icon up, which indexes the whole icon theme and the themes it inherits
//! (Papirus-Dark, Papirus, breeze-dark, breeze, Adwaita, hicolor: about 470 ms); and the first surface realized with
//! GL loaded the GL driver (glvnd opening Mesa's EGL library and libgallium: about 74 ms). Both are needed before
//! anything shows, but neither needs the main thread:
//!
//! - [`gl_driver`] opens the libraries glvnd will open, on a worker; GTK's GL set-up then finds them loaded.
//! - [`icon_theme`] makes the first lookup on a worker. GTK documents its icon theme as usable from other threads
//!   once it is set up on the main thread (lookups take the theme's lock); the main thread's first lookup then finds
//!   the index made, or waits for it under the lock rather than making it again.

#![allow(unsafe_code)] // dlopen, and one GTK call on another thread; see the comment at each

use std::ffi::{CString, c_void};
use std::path::{Path, PathBuf};

use gtk::glib::translate::ToGlibPtr;
use nix::libc;

/// Where glvnd reads the EGL vendors from, as it does (its environment variables first).
fn vendor_files() -> Vec<PathBuf> {
    if let Some(files) = std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES") {
        return std::env::split_paths(&files).collect();
    }
    let dirs = std::env::var_os("__EGL_VENDOR_LIBRARY_DIRS").map_or_else(
        || vec![PathBuf::from("/etc/glvnd/egl_vendor.d"), PathBuf::from("/usr/share/glvnd/egl_vendor.d")],
        |dirs| std::env::split_paths(&dirs).collect(),
    );
    let mut files: Vec<PathBuf> = dirs
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    files
}

/// The library a glvnd vendor file names.
fn vendor_library(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("ICD")?.get("library_path")?.as_str().map(str::to_owned)
}

/// Open the GL driver libraries glvnd will open, on a worker thread (kept open for the process's life).
pub fn gl_driver() {
    let spawned = std::thread::Builder::new().name("preload-gl".to_owned()).spawn(|| {
        for library in vendor_files().iter().filter_map(|file| vendor_library(file)) {
            let Ok(name) = CString::new(library) else { continue };
            // SAFETY: dlopen takes a NUL-terminated name; the dynamic loader serialises it with other threads'
            // loading. The handle is never closed (glvnd opens the same library and keeps it), so nothing it maps
            // is ever unmapped under a caller.
            let _handle: *mut c_void = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        }
    });
    if let Err(err) = spawned {
        glib::g_warning!("neodesk-shell", "the GL driver loads with the first surface: {err}");
    }
}

/// A pointer to an icon theme with a reference of its own, sent to the worker that looks it up.
struct Theme(*mut gtk::ffi::GtkIconTheme);

// SAFETY: GTK's icon theme may be used for lookups from any thread once it is set up on the main thread (gtkicontheme.c,
// "Threading"); the reference this holds keeps it alive, and dropping a reference is thread-safe in GObject.
unsafe impl Send for Theme {}

impl Drop for Theme {
    fn drop(&mut self) {
        // SAFETY: the reference taken in `icon_theme`.
        unsafe { glib::gobject_ffi::g_object_unref(self.0.cast()) };
    }
}

/// Index `display`'s icon theme on a worker thread (set up here, on the main thread, as GTK requires).
pub fn icon_theme(display: &gtk::gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    let pointer: *mut gtk::ffi::GtkIconTheme = theme.to_glib_none().0;
    // SAFETY: a live GObject; the new reference is released by `Theme`'s drop.
    unsafe { glib::gobject_ffi::g_object_ref(pointer.cast()) };
    let theme = Theme(pointer);
    let spawned = std::thread::Builder::new().name("preload-icons".to_owned()).spawn(move || {
        let theme = theme;
        // SAFETY: a lookup on a set-up icon theme, which GTK allows from any thread (it takes the theme's lock); the
        // name is NUL-terminated. Any lookup indexes the theme: this one only asks whether an icon exists.
        unsafe { gtk::ffi::gtk_icon_theme_has_icon(theme.0, c"neodesk".as_ptr()) };
        crate::trace::startup("icon theme indexed (on a worker)");
    });
    if let Err(err) = spawned {
        glib::g_warning!("neodesk-shell", "the icon theme is indexed with the first icon: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::vendor_library;

    #[test]
    fn a_vendor_file_names_its_library() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("50_mesa.json");
        std::fs::write(&file, r#"{"file_format_version": "1.0.0", "ICD": {"library_path": "libEGL_mesa.so.0"}}"#)
            .unwrap();
        assert_eq!(vendor_library(&file).as_deref(), Some("libEGL_mesa.so.0"));
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(vendor_library(&file), None);
    }
}
