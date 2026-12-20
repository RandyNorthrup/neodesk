// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Screen pictures kept on the GPU: buffers the compositor copies an output into (libgbm), shown by GTK as they are
//! (`GdkDmabufTextureBuilder`), and read back into memory only when a capture is saved.
//!
//! A copy into shared memory makes the compositor read the whole output back from the GPU on the key's path (42 ms
//! on the owner's machine at 2560 x 1600), then this process read it (13 ms) and GTK upload it again (19 ms). A copy
//! into a buffer of the GPU's own is a blit, and GTK samples that buffer directly: no pixel crosses to the CPU until
//! the save worker reads them, off the key's path ([`read`]).
//!
//! The buffer is tiled where the compositor and GTK share a tiled layout: rendering into linear memory is slow work for
//! the GPU (on the owner's, in the nested Hyprland, a copy took 18.8 ms into a linear buffer and 10.8 into a tiled one).
//!
//! The foreign calls are libgbm's (allocating a buffer, exporting it as a DMA-BUF and mapping it to be read: the driver
//! turns a tiled one into rows) and GTK's unsafe builders (the texture takes a file descriptor it does not own). Every
//! call site states why it is sound. Nothing here keeps a raw pointer past the call that uses it: a [`Device`] owns
//! its `gbm_device` and the file it was made on; a [`Dmabuf`] is plain data and an owned file descriptor.
#![allow(unsafe_code)] // libgbm and GTK's DMA-BUF builder; every call site states why it is sound

use std::ffi::{c_int, c_uint, c_void};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;

use gtk::gdk;

/// `GBM_BO_USE_RENDERING`: the compositor renders (blits) into it.
const USE_RENDERING: u32 = 1 << 2;
/// `GBM_BO_USE_LINEAR`: rows in memory order, so GTK, the compositor and a CPU mapping all read it the same way.
const USE_LINEAR: u32 = 1 << 4;
/// `GBM_BO_IMPORT_FD_MODIFIER` and `GBM_BO_TRANSFER_READ`.
const IMPORT_FD_MODIFIER: u32 = 0x5504;
const TRANSFER_READ: u32 = 1;
/// `GBM_MAX_PLANES`.
const MAX_PLANES: usize = 4;
/// `DRM_FORMAT_MOD_LINEAR` and `DRM_FORMAT_MOD_INVALID` (a layout only the driver knows).
const LINEAR: u64 = 0;
const INVALID: u64 = 0x00ff_ffff_ffff_ffff;
/// Bytes a pixel, in every format the screen is copied in.
const BYTES: u32 = 4;

#[repr(C)]
struct GbmDevice {
    _opaque: [u8; 0],
}

#[repr(C)]
struct GbmBo {
    _opaque: [u8; 0],
}

/// `struct gbm_import_fd_modifier_data`.
#[repr(C)]
struct ImportFdModifier {
    width: u32,
    height: u32,
    format: u32,
    num_fds: u32,
    fds: [c_int; MAX_PLANES],
    strides: [c_int; MAX_PLANES],
    offsets: [c_int; MAX_PLANES],
    modifier: u64,
}

#[link(name = "gbm")]
unsafe extern "C" {
    fn gbm_create_device(fd: c_int) -> *mut GbmDevice;
    fn gbm_device_destroy(device: *mut GbmDevice);
    fn gbm_bo_create(device: *mut GbmDevice, width: u32, height: u32, format: u32, flags: u32) -> *mut GbmBo;
    fn gbm_bo_create_with_modifiers2(
        device: *mut GbmDevice,
        width: u32,
        height: u32,
        format: u32,
        modifiers: *const u64,
        count: c_uint,
        flags: u32,
    ) -> *mut GbmBo;
    fn gbm_bo_get_plane_count(bo: *mut GbmBo) -> c_int;
    fn gbm_bo_get_fd(bo: *mut GbmBo) -> c_int;
    fn gbm_bo_get_stride_for_plane(bo: *mut GbmBo, plane: c_int) -> u32;
    fn gbm_bo_get_offset(bo: *mut GbmBo, plane: c_int) -> u32;
    fn gbm_bo_get_modifier(bo: *mut GbmBo) -> u64;
    fn gbm_bo_destroy(bo: *mut GbmBo);
    fn gbm_device_get_format_modifier_plane_count(device: *mut GbmDevice, format: u32, modifier: u64) -> c_int;
    fn gbm_bo_import(device: *mut GbmDevice, kind: u32, buffer: *mut c_void, usage: u32) -> *mut GbmBo;
    fn gbm_bo_map(
        bo: *mut GbmBo,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        flags: u32,
        stride: *mut u32,
        map_data: *mut *mut c_void,
    ) -> *mut c_void;
    fn gbm_bo_unmap(bo: *mut GbmBo, map_data: *mut c_void);
}

/// A GPU's buffer allocator (one render node), used on the thread that opened it.
pub struct Device {
    gbm: NonNull<GbmDevice>,
    path: Arc<Path>,
    _node: File, // gbm_device keeps using the file; it is closed after the device is destroyed (field order)
}

impl Device {
    /// libgbm on the render node at `path`.
    ///
    /// # Errors
    /// The node cannot be opened, or libgbm has no backend for it.
    pub fn open(path: &Path) -> Result<Self, String> {
        let node = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        // SAFETY: the descriptor is open (`node` owns it) and outlives the device: `Drop` destroys the device first,
        // and the field is dropped after that.
        let device = unsafe { gbm_create_device(node.as_raw_fd()) };
        let device = NonNull::new(device).ok_or_else(|| format!("libgbm has no backend for {}", path.display()))?;
        Ok(Self { gbm: device, path: Arc::from(PathBuf::from(path)), _node: node })
    }

    /// A single-plane buffer of `width` by `height` pixels in the DRM `fourcc` format, exported as a DMA-BUF: laid out
    /// as the driver likes best of `modifiers` (what whoever draws into it and whoever shows it both take), else linear.
    ///
    /// # Errors
    /// The GPU cannot allocate it in that format, or not as one plane.
    pub fn allocate(&self, fourcc: u32, modifiers: &[u64], width: u32, height: u32) -> Result<Dmabuf, String> {
        let one_plane: Vec<u64> = modifiers.iter().copied().filter(|m| self.is_one_plane(fourcc, *m)).collect();
        if let Some(count) = u32::try_from(one_plane.len()).ok().filter(|count| *count > 0) {
            // SAFETY: `device` is a live gbm_device (made in `open`, destroyed only in `Drop`); `one_plane` holds
            // `count` u64s, read during the call only; a null result is handled.
            let bo = unsafe {
                gbm_bo_create_with_modifiers2(
                    self.gbm.as_ptr(),
                    width,
                    height,
                    fourcc,
                    one_plane.as_ptr(),
                    count,
                    USE_RENDERING,
                )
            };
            if let Ok(buffer) = self.export(bo, fourcc, width, height) {
                return Ok(buffer);
            }
        }
        // SAFETY: `device` is a live gbm_device; the arguments are plain numbers; a null result is handled.
        let bo = unsafe { gbm_bo_create(self.gbm.as_ptr(), width, height, fourcc, USE_RENDERING | USE_LINEAR) };
        self.export(bo, fourcc, width, height)
    }

    fn is_one_plane(&self, fourcc: u32, modifier: u64) -> bool {
        // SAFETY: `device` is a live gbm_device; the call only looks the two numbers up.
        let planes = || unsafe { gbm_device_get_format_modifier_plane_count(self.gbm.as_ptr(), fourcc, modifier) };
        modifier != INVALID && modifier != LINEAR && planes() == 1
    }

    fn export(&self, bo: *mut GbmBo, fourcc: u32, width: u32, height: u32) -> Result<Dmabuf, String> {
        let Some(bo) = NonNull::new(bo) else {
            return Err(format!("the GPU cannot allocate a {width}x{height} buffer in format {fourcc:#010x}"));
        };
        // SAFETY: `bo` is the live buffer just made; each getter only reads it. The descriptor gbm_bo_get_fd returns
        // is a new one this process owns (or -1, checked before it is wrapped). The buffer object is destroyed once,
        // here, after its descriptor was taken: the DMA-BUF keeps the memory alive by itself.
        let exported = unsafe {
            let planes = gbm_bo_get_plane_count(bo.as_ptr());
            let fd = gbm_bo_get_fd(bo.as_ptr());
            let stride = gbm_bo_get_stride_for_plane(bo.as_ptr(), 0);
            let offset = gbm_bo_get_offset(bo.as_ptr(), 0);
            let modifier = gbm_bo_get_modifier(bo.as_ptr());
            let fd = (fd >= 0).then(|| OwnedFd::from_raw_fd(fd));
            gbm_bo_destroy(bo.as_ptr());
            (planes, fd, stride, offset, modifier)
        };
        match exported {
            (1, Some(fd), stride, offset, modifier) => {
                Ok(Dmabuf { fd, fourcc, modifier, width, height, stride, offset, node: Arc::clone(&self.path) })
            }
            (planes, ..) => Err(format!("the GPU's buffer is not one exported plane ({planes} planes)")),
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: made by gbm_create_device and destroyed only here; every buffer it made was destroyed already
        // (only their DMA-BUFs, independent of the device, remain).
        unsafe { gbm_device_destroy(self.gbm.as_ptr()) };
    }
}

/// One plane of pixels in GPU memory: its DMA-BUF and layout. Plain data; the descriptor is this process's own.
#[derive(Debug)]
pub struct Dmabuf {
    /// The DMA-BUF.
    pub fd: OwnedFd,
    /// DRM fourcc.
    pub fourcc: u32,
    /// DRM format modifier.
    pub modifier: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    /// Where the first row starts.
    pub offset: u32,
    /// The GPU it is on.
    node: Arc<Path>,
}

impl Dmabuf {
    /// Another handle to the same buffer (a duplicated descriptor).
    ///
    /// # Errors
    /// No descriptor is left.
    pub fn share(&self) -> Result<Self, String> {
        let fd = self.fd.try_clone().map_err(|err| format!("the screen's buffer cannot be shared: {err}"))?;
        Ok(Self { fd, node: Arc::clone(&self.node), ..*self })
    }
}

/// The opaque twin of a fourcc with alpha: a copied screen's fourth byte is whatever the compositor left there.
#[must_use]
pub fn opaque(fourcc: u32) -> u32 {
    let [a, b, c, d] = fourcc.to_le_bytes();
    u32::from_le_bytes([if a == b'A' { b'X' } else { a }, b, c, d])
}

/// The buffer as GTK's texture, sampled where it lies (no copy). The texture holds a descriptor of its own until GTK
/// releases it.
///
/// # Errors
/// GTK cannot show this format or modifier on `display` (no DMA-BUF import), or no descriptor is left.
pub fn texture(buffer: &Dmabuf, display: &gdk::Display) -> Result<gdk::Texture, String> {
    let held = buffer.share()?;
    let raw = held.fd.as_raw_fd();
    let builder = gdk::DmabufTextureBuilder::new()
        .set_display(display)
        .set_width(buffer.width)
        .set_height(buffer.height)
        .set_fourcc(opaque(buffer.fourcc))
        .set_modifier(buffer.modifier)
        .set_premultiplied(true)
        .set_n_planes(1)
        .set_stride(0, buffer.stride)
        .set_offset(0, buffer.offset);
    // SAFETY: `raw` is `held`'s open descriptor, and `held` is kept open for as long as GTK may read the buffer: on
    // success it becomes the texture's own data below, dropped (closed) when the texture is finalized; on failure it
    // is dropped here and GTK kept nothing.
    let built = unsafe { builder.set_fd(0, raw).build() };
    let texture = built.map_err(|err| format!("GTK cannot show the screen's buffer: {err}"))?;
    // SAFETY: the key is this module's alone and only ever holds a `Dmabuf`; nothing reads it back.
    unsafe { glib::prelude::ObjectExt::set_data(&texture, HELD_KEY, held) };
    Ok(texture)
}

/// The texture's own descriptor of its buffer, kept as its data.
const HELD_KEY: &str = "neodesk-screenshot-dmabuf";

/// The buffer's pixels, read back into memory as rows top to bottom without padding (the driver turns a tiled buffer
/// into rows), their bytes as the compositor wrote them.
///
/// On a device of its own, so any thread may read (a [`Device`] stays on its thread): off a key's path.
///
/// # Errors
/// The driver cannot map it.
pub fn read(buffer: &Dmabuf) -> Result<Vec<u8>, String> {
    let device = Device::open(&buffer.node)?;
    let int = |v: u32| c_int::try_from(v).map_err(|_| "the screen's buffer is too large".to_owned());
    let mut import = ImportFdModifier {
        width: buffer.width,
        height: buffer.height,
        format: buffer.fourcc,
        num_fds: 1,
        fds: [buffer.fd.as_raw_fd(), -1, -1, -1],
        strides: [int(buffer.stride)?, 0, 0, 0],
        offsets: [int(buffer.offset)?, 0, 0, 0],
        modifier: buffer.modifier,
    };
    // SAFETY: `device` is live, and `import` is the struct IMPORT_FD_MODIFIER names, read during the call only; its one
    // descriptor is open (`buffer` owns it; libgbm takes its own reference). A null result is handled.
    let bo = unsafe { gbm_bo_import(device.gbm.as_ptr(), IMPORT_FD_MODIFIER, (&raw mut import).cast(), USE_RENDERING) };
    let Some(bo) = NonNull::new(bo) else { return Err("the screen's buffer cannot be read (not imported)".to_owned()) };
    let (mut stride, mut map_data) = (0_u32, std::ptr::null_mut::<c_void>());
    // SAFETY: `bo` is the live buffer imported above; the box is its whole size; `stride` and `map_data` are live locals
    // the call writes. A null result is handled.
    let mapped = unsafe {
        gbm_bo_map(bo.as_ptr(), 0, 0, buffer.width, buffer.height, TRANSFER_READ, &raw mut stride, &raw mut map_data)
    };
    let rows = NonNull::new(mapped.cast::<u8>()).filter(|_| stride >= buffer.width * BYTES).map(|start| {
        let row = usize::try_from(buffer.width * BYTES).unwrap_or(0);
        let step = usize::try_from(stride).unwrap_or(0);
        let height = usize::try_from(buffer.height).unwrap_or(0);
        let mut out = Vec::with_capacity(row * height);
        for y in 0..height {
            // SAFETY: the mapping holds `height` rows `step` bytes apart, each at least `row` bytes (checked above);
            // the slice is copied out at once, before the unmapping below.
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(start.as_ptr().add(y * step), row) });
        }
        out
    });
    // SAFETY: the mapping (if one was made) is unmapped once, then the imported buffer destroyed once, before the
    // device that made it; nothing refers to either any more.
    unsafe {
        if !mapped.is_null() {
            gbm_bo_unmap(bo.as_ptr(), map_data);
        }
        gbm_bo_destroy(bo.as_ptr());
    }
    rows.ok_or_else(|| "the screen's buffer cannot be read (not mapped)".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_screen_is_shown_opaque() {
        assert_eq!(opaque(u32::from_le_bytes(*b"AR24")), u32::from_le_bytes(*b"XR24"));
        assert_eq!(opaque(u32::from_le_bytes(*b"AB30")), u32::from_le_bytes(*b"XB30"));
        assert_eq!(opaque(u32::from_le_bytes(*b"XR24")), u32::from_le_bytes(*b"XR24"));
    }
}
