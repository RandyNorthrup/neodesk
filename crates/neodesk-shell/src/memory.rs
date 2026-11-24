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

#![allow(unsafe_code)] // two calls into glibc's allocator and one environment variable set; see the comment at each

use std::cell::RefCell;
use std::time::Duration;

use gtk::prelude::*;
use nix::libc;

/// A block this large or larger is a picture or a drawing, not the small allocations of everyday work.
pub const LARGE: libc::c_int = 1 << 20;

/// How long after the last burst of work freed memory is handed back: past a surface's closing and its last frames,
/// and only once a run of quick openings (a switcher flicked through, OSD keys held) has stopped.
pub const SETTLE: Duration = Duration::from_secs(2);

thread_local! {
    /// The pending hand-back, put off again by every burst that ends before it runs.
    static PENDING: RefCell<Option<glib::Source>> = const { RefCell::new(None) };
    /// The windows whose hiding is watched (each once).
    static WATCHED: RefCell<Vec<glib::WeakRef<gtk::Window>>> = const { RefCell::new(Vec::new()) };
}

/// Make glibc map every block of at least [`LARGE`] by itself, and return it to the system when it is freed.
///
/// Call it first in `main`, before any other thread exists.
pub fn return_large_buffers() {
    // SAFETY: mallopt only changes the allocator's parameters (it takes the allocator's own lock); the parameter
    // and value are valid for glibc, and no allocation is in flight on another thread (there is none yet).
    let done = unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, LARGE) };
    if done != 1 {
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

/// Hand the free pages of the heap and of every thread's arena back to the system now; whether any were.
#[must_use = "whether any memory went back"]
pub fn return_freed() -> bool {
    // SAFETY: malloc_trim takes each arena's lock in turn and only releases pages no allocation uses; it is safe to
    // call from any thread at any time.
    unsafe { libc::malloc_trim(0) == 1 }
}

/// A burst of work is over: hand freed memory back [`SETTLE`] from now, unless another burst ends first.
///
/// The hand-back runs on the thread-default main context at low priority, so a key's work always comes first.
pub fn settle() {
    let source = glib::timeout_source_new(SETTLE, None, glib::Priority::LOW, || {
        PENDING.with(|pending| pending.borrow_mut().take());
        let start = std::time::Instant::now();
        let any = return_freed();
        if crate::trace::enabled() {
            glib::g_message!("neodesk-shell", "freed memory handed back ({any}): {} µs", start.elapsed().as_micros());
        }
        glib::ControlFlow::Break
    });
    source.attach(Some(&glib::MainContext::ref_thread_default()));
    if let Some(earlier) = PENDING.with(|pending| pending.borrow_mut().replace(source)) {
        earlier.destroy();
    }
}

/// Whether a hand-back is waiting.
#[must_use]
pub fn settling() -> bool {
    PENDING.with(|pending| pending.borrow().is_some())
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

#[cfg(test)]
mod tests {
    use super::{PENDING, SETTLE, settle, settling};

    fn pending() -> glib::Source {
        PENDING.with(|pending| pending.borrow().clone()).expect("a hand-back waits")
    }

    #[test]
    fn one_hand_back_waits_for_the_last_burst_to_settle() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                assert!(!settling());
                settle();
                let first = pending();
                let start = std::time::Instant::now();
                settle();
                assert!(first.is_destroyed(), "a later burst puts the hand-back off");
                assert!(!pending().is_destroyed());
                assert_eq!(pending().context().as_ref(), Some(&context), "on the thread-default context");
                while settling() {
                    context.iteration(true);
                }
                let waited = start.elapsed();
                assert!(waited >= SETTLE, "it ran only once the last burst settled: {waited:?}");
            })
            .expect("the test's context");
    }
}
