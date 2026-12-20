// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Asking the kernel to raise the GPU's clock for a copy someone is waiting for (i915 only, no privilege needed).
//!
//! A GPU at rest runs at its lowest clock and takes tens of milliseconds of work to rise. i915 raises it at once
//! ("waitboost") when a client waits for work that is queued and has not started: `DRM_IOCTL_I915_GEM_WAIT` (allowed on
//! a render node) looks at every fence of the buffer first and boosts for each such request, and only then waits. With
//! a timeout of 0 it does not wait at all. So the compositor's copy is urged by asking, of the buffer it copies into,
//! "done yet?" from the moment it was asked until it is: nothing is submitted to the GPU and nothing blocks.
//!
//! The foreign calls are four ioctls. Every one is sound for the same reasons, stated where it is made; the number of
//! the wait is i915's alone (another driver gives it another meaning), so a [`Booster`] exists only for a node whose
//! driver says it is i915.
#![allow(unsafe_code)] // DRM ioctls; every call site states why it is sound

use std::fs::File;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::path::Path;
use std::sync::Arc;

use nix::errno::Errno;
use sys::{GemClose, GemWait, PrimeHandle, Version};

const DRIVER: &[u8] = b"i915";

/// The kernel's structs (`drm.h`, `i915_drm.h`) and ioctls, as it defines them.
mod sys {
    use std::ffi::{c_char, c_int};

    const DRM: u8 = b'd';

    /// `struct drm_version`.
    #[repr(C)]
    pub struct Version {
        pub major: c_int,
        pub minor: c_int,
        pub patch: c_int,
        pub name_len: usize,
        pub name: *mut c_char,
        pub date_len: usize,
        pub date: *mut c_char,
        pub desc_len: usize,
        pub desc: *mut c_char,
    }

    /// `struct drm_prime_handle`.
    #[repr(C)]
    pub struct PrimeHandle {
        pub handle: u32,
        pub flags: u32,
        pub fd: i32,
    }

    /// `struct drm_gem_close`.
    #[repr(C)]
    pub struct GemClose {
        pub handle: u32,
        pub pad: u32,
    }

    /// `struct drm_i915_gem_wait`.
    #[repr(C)]
    pub struct GemWait {
        pub handle: u32,
        pub flags: u32,
        pub timeout_ns: i64,
    }

    nix::ioctl_readwrite!(drm_version, DRM, 0x00, Version);
    nix::ioctl_write_ptr!(drm_gem_close, DRM, 0x09, GemClose);
    nix::ioctl_readwrite!(drm_prime_fd_to_handle, DRM, 0x2e, PrimeHandle);
    nix::ioctl_readwrite!(i915_gem_wait, DRM, 0x40 + 0x2c, GemWait);
}

/// A render node of i915's, opened for this alone: a GEM handle belongs to the open file, and libgbm's are closed by
/// libgbm only.
#[derive(Clone)]
pub struct Booster(Arc<File>);

impl Booster {
    /// The render node at `path`, when its driver is i915.
    #[must_use]
    pub fn open(path: &Path) -> Option<Self> {
        let node = std::fs::OpenOptions::new().read(true).write(true).open(path).ok()?;
        asks(&driver(&node)?).then(|| Self(Arc::new(node)))
    }

    /// The work queued for the buffer behind the DMA-BUF `fd`.
    #[must_use]
    pub fn work(&self, fd: BorrowedFd<'_>) -> Option<Work> {
        let mut prime = PrimeHandle { handle: 0, flags: 0, fd: fd.as_raw_fd() };
        // SAFETY: the node and the DMA-BUF are open for the call; `prime` is the struct this ioctl reads and writes, a
        // live local. The kernel takes its own reference to the buffer; the handle is closed once, in `Drop`.
        unsafe { sys::drm_prime_fd_to_handle(self.0.as_raw_fd(), &raw mut prime) }.ok()?;
        Some(Work { node: Arc::clone(&self.0), handle: prime.handle })
    }
}

/// Whether `driver` is the one whose wait boosts (and whose ioctl numbers these are).
fn asks(driver: &[u8]) -> bool {
    driver == DRIVER
}

fn driver(node: &File) -> Option<Vec<u8>> {
    let mut name = [0_u8; 16];
    let mut version = Version {
        major: 0,
        minor: 0,
        patch: 0,
        name_len: name.len(),
        name: name.as_mut_ptr().cast(),
        date_len: 0,
        date: std::ptr::null_mut(),
        desc_len: 0,
        desc: std::ptr::null_mut(),
    };
    // SAFETY: the node is open; `version` is the struct this ioctl reads and writes, a live local; the kernel writes at
    // most `name_len` bytes to `name` (a live local of that size) and nothing where a length is 0.
    unsafe { sys::drm_version(node.as_raw_fd(), &raw mut version) }.ok()?;
    name.get(..version.name_len).map(<[u8]>::to_vec)
}

/// How the work queued for a buffer stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queued {
    /// None: not queued yet, or done.
    Nothing,
    /// There is some, not done.
    Unfinished,
    /// The driver does not say (it will not be asked again).
    Unknown,
}

/// The work queued for one buffer. Not shared between threads, not copied: one owner closes the handle.
pub struct Work {
    node: Arc<File>,
    handle: u32,
}

impl Work {
    /// Boost the GPU for what is queued for the buffer and has not started; how that work stands. Returns at once.
    #[must_use]
    pub fn urge(&self) -> Queued {
        let mut wait = GemWait { handle: self.handle, flags: 0, timeout_ns: 0 };
        // SAFETY: the node is open and the handle is this file's (closed only in `Drop`); `wait` is the struct this
        // ioctl reads and writes, a live local; the node's driver is i915 (`Booster::open`).
        let asked = unsafe { sys::i915_gem_wait(self.node.as_raw_fd(), &raw mut wait) };
        match asked {
            Err(Errno::ETIME) => Queued::Unfinished,
            Ok(_) => Queued::Nothing,
            Err(_) => Queued::Unknown,
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let close = GemClose { handle: self.handle, pad: 0 };
        // SAFETY: the handle is this file's, closed once, here; `close` is the struct this ioctl reads, a live local. A
        // failure leaves the handle to the file's own closing.
        let _ = unsafe { sys::drm_gem_close(self.node.as_raw_fd(), &raw const close) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_i915_is_asked() {
        assert!(Booster::open(Path::new("/dev/null")).is_none(), "no DRM node");
        assert!(Booster::open(Path::new("/dev/dri/no-such-node")).is_none());
        assert!(asks(b"i915"));
        for other in [&b"xe"[..], b"amdgpu", b"nouveau", b"nvidia-drm", b"vgem", b"i915x", b""] {
            assert!(!asks(other), "the number means something else to {}", String::from_utf8_lossy(other));
        }
    }
}
