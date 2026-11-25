//! The allocator, set for a resident process whose work comes in bursts: memory freed after a burst goes back to
//! the system.
//!
//! Two things kept freed memory resident, both measured on the owner's setup (harness with the owner's volumes, icon
//! theme and wallpaper, heaptrack; then live):
//!
//! - glibc serves a block of at least its mmap threshold (128 KiB to start with) from a mapping of its own, unmapped
//!   when freed. But each time such a block is freed it raises the threshold to that block's size (up to 32 MiB), so
//!   after the first picture every later one (a decoded wallpaper, a texture's upload, a drawing made ahead, a window
//!   capture) came from the heap or a thread's arena and stayed there once freed. [`return_large_buffers`] fixes the
//!   threshold at [`LARGE`].
//! - The heap and the threads' arenas only shrink from their top. A burst of work allocates far more than it keeps
//!   (start-up: Mesa compiling the renderer's shaders for the rehearsals peaks at 24 MB and keeps 9; GTK indexing the
//!   icon theme; every SVG icon parsed), and what it keeps sits between the freed pages, so the heap stayed at its
//!   peak: with Papirus-Dark, 126 MB anonymous after start and ten switcher openings, of which heaptrack found 64 MB
//!   still allocated. Only `malloc_trim` hands back free pages from the middle of the heap and the arenas, so
//!   [`settle`] runs it once a burst is over (the start-up work done, a surface hidden): 89 MB after the same use.
//!
//! GTK's GPU renderer keeps what it made (its GL programs, glyphs, uploads) in a cache it empties of anything unused
//! for 15 s. The surfaces' first drawings are made ahead so that a first opening costs what a later one does
//! (`ui/rehearse.rs`), but a surface opened more than 15 s later found its programs gone and made them again in its
//! first frame: the screenshot toolbar's seven, 60 to 80 ms in the test compositor (`GSK_DEBUG=shaders`). So
//! [`keep_gpu_caches`] makes it an hour. Textures whose `GdkTexture` is gone are still dropped at once (GTK collects
//! them before the next frame once a megapixel of them is dead, whatever the timeout), so a frozen screen's or a
//! window picture's GPU copy does not outlive it.

#![allow(unsafe_code)] // one environment variable set; see the comment there

use std::cell::RefCell;

use gtk::prelude::*;

pub use neodesk_core::memory::{LARGE, SETTLE, return_freed, settling};

thread_local! {
    /// The windows whose hiding is watched (each once).
    static WATCHED: RefCell<Vec<glib::WeakRef<gtk::Window>>> = const { RefCell::new(Vec::new()) };
}

/// Make glibc map every block of at least [`LARGE`] by itself, and return it to the system when it is freed.
///
/// Call it first in `main`, before any other thread exists.
pub fn return_large_buffers() {
    if !neodesk_core::memory::return_large_buffers() {
        glib::g_warning!("neodesk-shell", "the allocator keeps its own mmap threshold: freed pictures stay in memory");
    }
}

/// How long GTK's GPU renderer keeps what it made and has not used since (its default is 15 s).
pub const GPU_CACHE_S: &str = "3600";
/// The environment variable GTK reads it from, as its renderer starts.
const GPU_CACHE_VARIABLE: &str = "GSK_CACHE_TIMEOUT";

/// Make GTK's GPU renderer keep its programs, glyphs and uploads for [`GPU_CACHE_S`] of not being used, unless the
/// environment already says how long.
///
/// Call it first in `main`, before any other thread exists.
pub fn keep_gpu_caches() {
    if std::env::var_os(GPU_CACHE_VARIABLE).is_some() {
        return;
    }
    // SAFETY: the process has one thread (no other can read or write the environment meanwhile), and GTK reads the
    // variable later, when its renderer starts.
    unsafe { std::env::set_var(GPU_CACHE_VARIABLE, GPU_CACHE_S) };
}

/// A burst of work is over: hand freed memory back [`SETTLE`] from now, unless another burst ends first.
pub fn settle() {
    neodesk_core::memory::settle_then(|any, took| {
        if crate::trace::enabled() {
            glib::g_message!("neodesk-shell", "freed memory handed back ({any}): {} µs", took.as_micros());
        }
    });
}

/// [`settle`] whenever one of this process's windows hides, now and for every window made later: a hidden surface
/// is a finished burst (its drawings, captures and icons freed).
pub fn settle_when_windows_hide() {
    let toplevels = gtk::Window::toplevels();
    watch_windows(&toplevels, 0, toplevels.n_items());
    toplevels.connect_items_changed(|list, position, _removed, added| watch_windows(list, position, added));
}

fn watch_windows(list: &gio::ListModel, position: u32, added: u32) {
    for index in position..position + added {
        let Some(window) = list.item(index).and_downcast::<gtk::Window>() else { continue };
        let known = WATCHED.with(|watched| {
            let mut watched = watched.borrow_mut();
            watched.retain(|weak| weak.upgrade().is_some());
            let known = watched.iter().any(|weak| weak.upgrade().as_ref() == Some(&window));
            if !known {
                watched.push(window.downgrade());
            }
            known
        });
        if !known {
            window.connect_hide(|_| settle());
        }
    }
}
