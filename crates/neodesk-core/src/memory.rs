// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The allocator of a resident process whose work comes in bursts: memory freed after a burst goes back to the system.
//!
//! - glibc serves a block of at least its mmap threshold (128 KiB to start with) from a mapping of its own, unmapped
//!   when freed, but raises the threshold to the size of each such block that is freed (up to 32 MiB): later pictures
//!   come from the heap and stay there once freed. [`return_large_buffers`] fixes the threshold at [`LARGE`].
//! - The heap and the threads' arenas only shrink from their top, and each thread that works may get an arena of its
//!   own (a folder listed, a search run). What was freed in the middle goes back only through `malloc_trim`:
//!   [`settle_then`] runs it once a burst is over. Measured: File Explorer opening and closing a 10 000-item folder kept
//!   8 to 10 MB more each time (nothing of it still allocated); `neodesk-shell` kept 126 MB of which it used 64.
//!
//! GTK's GPU renderer keeps what it made (its GL programs, glyphs, uploads) in a cache it empties of anything unused for
//! 15 s: a resident process's surface opened later made its GL programs again in its first frame (3 to 25 ms each on
//! Mesa: the screenshot toolbar's seven, 60 to 80 ms; a File Explorer window's ten, and its first folder's four).
//! [`keep_gpu_caches`] makes it [`GPU_CACHE_S`]. Textures whose `GdkTexture` is gone are still dropped at once (GTK
//! collects them before the next frame once a megapixel of them is dead, whatever the timeout).

#![allow(unsafe_code)] // two calls into glibc's allocator and one environment variable set; see the comment at each

use std::cell::RefCell;
use std::time::Duration;

use nix::libc;

/// A block this large or larger is mapped directly with `mmap` and unmapped straight back to the kernel when freed.
pub const LARGE: libc::c_int = 256 * 1024;
/// Maximum glibc malloc arenas per process so multi-threaded GTK apps never hoard 64 MiB per worker thread.
const MAX_ARENAS: libc::c_int = 2;
/// Heap top trim threshold (`128 KiB`) so freed heap bursts return to the OS aggressively.
const TRIM_THRESHOLD: libc::c_int = 128 * 1024;

/// How long after the last burst of work freed memory is handed back: past a surface's closing and its last frames,
/// and only once a run of quick openings (a switcher flicked through, OSD keys held) has stopped.
pub const SETTLE: Duration = Duration::from_secs(2);

thread_local! {
    /// The pending hand-back, put off again by every burst that ends before it runs.
    static PENDING: RefCell<Option<glib::Source>> = const { RefCell::new(None) };
}

/// Configure glibc's allocator for low-footprint desktop apps: cap thread arenas at [`MAX_ARENAS`], trim the heap at
/// [`TRIM_THRESHOLD`], and `mmap` every block of at least [`LARGE`] directly so freed buffers return to the kernel.
///
/// Call it first in `main`, before any other thread exists.
#[must_use = "whether the allocator took it"]
pub fn return_large_buffers() -> bool {
    // SAFETY: mallopt only changes the allocator's parameters (it takes the allocator's own lock); the parameters
    // and values are valid for glibc, and no allocation is in flight on another thread (there is none yet).
    unsafe {
        let _ = libc::mallopt(libc::M_ARENA_MAX, MAX_ARENAS);
        let _ = libc::mallopt(libc::M_TRIM_THRESHOLD, TRIM_THRESHOLD);
        libc::mallopt(libc::M_MMAP_THRESHOLD, LARGE) == 1
    }
}

/// How long GTK's GPU renderer keeps what it made and has not used since (its default is 15 s).
/// Two minutes keeps active shaders and glyphs warm across repeated openings without hoarding
/// `HiDPI` full-screen render targets for an hour (which pushed the resident shell past cgroup limits).
pub const GPU_CACHE_S: &str = "120";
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

/// A burst of work is over: hand freed memory back [`SETTLE`] from now, unless another burst ends first, and tell
/// `done` whether any was and how long it took.
///
/// The hand-back runs on the thread-default main context at low priority, so a key's work always comes first.
pub fn settle_then(done: impl Fn(bool, Duration) + Send + 'static) {
    let source = glib::timeout_source_new(SETTLE, None, glib::Priority::LOW, move || {
        PENDING.with(|pending| pending.borrow_mut().take());
        let start = std::time::Instant::now();
        let any = return_freed();
        done(any, start.elapsed());
        glib::ControlFlow::Break
    });
    source.attach(Some(&glib::MainContext::ref_thread_default()));
    if let Some(earlier) = PENDING.with(|pending| pending.borrow_mut().replace(source)) {
        earlier.destroy();
    }
}

/// [`settle_then`] with nobody to tell.
pub fn settle() {
    settle_then(|_, _| {});
}

/// Whether a hand-back is waiting.
#[must_use]
pub fn settling() -> bool {
    PENDING.with(|pending| pending.borrow().is_some())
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
