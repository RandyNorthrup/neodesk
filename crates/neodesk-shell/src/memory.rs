//! The allocator, set for a resident process that handles whole pictures: a large buffer goes back to the system
//! as soon as it is freed.
//!
//! glibc serves a block of at least its mmap threshold (128 KiB to start with) from a mapping of its own, unmapped
//! when freed. But each time such a block is freed it raises the threshold to that block's size (up to 32 MiB), so
//! after the first picture, every later one (a decoded wallpaper, a texture's upload, a drawing made ahead, a window
//! capture) came from the heap or a thread's arena, and stayed there once freed: on the owner's machine the desktop
//! process grew from 146 to 191 MB at start with an image wallpaper and to 228 MB after ten switcher openings, 59 MB
//! of it freed memory held in the heap and arenas. With the threshold set, glibc no longer moves it: a block of at
//! least [`LARGE`] is always a mapping of its own, and nothing else changes (harness, the owner's volumes and
//! wallpaper: 169 MB after start and after the openings).

#![allow(unsafe_code)] // one call into glibc's allocator settings; see the comment at the call

use nix::libc;

/// A block this large or larger is a picture or a drawing, not the small allocations of everyday work.
pub const LARGE: libc::c_int = 1 << 20;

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
