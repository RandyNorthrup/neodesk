//! Screen pictures kept on the GPU: buffers the compositor copies an output into (libgbm), shown by GTK as they are
//! (`GdkDmabufTextureBuilder`), and read back into memory only when a capture is saved.
//!
//! A copy into shared memory makes the compositor read the whole output back from the GPU on the key's path (42 ms
//! on the owner's machine at 2560 x 1600), then this process read it (13 ms) and GTK upload it again (19 ms). A copy
//! into a buffer of the GPU's own is a blit, and GTK samples that buffer directly: no pixel crosses to the CPU until
//! the save worker reads them, off the key's path ([`read`]).
//!
//! The foreign calls are libgbm's (allocating a buffer and exporting it as a DMA-BUF), `mmap` and the DMA-BUF sync
//! ioctl (reading it back), and GTK's unsafe builders (the texture takes a file descriptor it does not own). Every
//! call site states why it is sound. Nothing here keeps a raw pointer past the call that uses it: a [`Device`] owns
//! its `gbm_device` and the file it was made on; a [`Dmabuf`] is plain data and an owned file descriptor.
#![allow(unsafe_code)] // libgbm, mmap and GTK's DMA-BUF builder; every call site states why it is sound

use std::ffi::{c_int, c_void};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::ptr::NonNull;

use gtk::gdk;
use nix::libc;

/// `GBM_BO_USE_RENDERING`: the compositor renders (blits) into it.
const USE_RENDERING: u32 = 1 << 2;
/// `GBM_BO_USE_LINEAR`: rows in memory order, so GTK, the compositor and a CPU mapping all read it the same way.
const USE_LINEAR: u32 = 1 << 4;
/// `DMA_BUF_IOCTL_SYNC`: `_IOW('b', 0, struct dma_buf_sync)`, the struct one 64-bit word.
const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_START: u64 = 0;
const DMA_BUF_SYNC_END: u64 = 1 << 2;

#[repr(C)]
struct GbmDevice {
    _opaque: [u8; 0],
}

#[repr(C)]
struct GbmBo {
    _opaque: [u8; 0],
}

#[link(name = "gbm")]
unsafe extern "C" {
    fn gbm_create_device(fd: c_int) -> *mut GbmDevice;
    fn gbm_device_destroy(device: *mut GbmDevice);
    fn gbm_bo_create(device: *mut GbmDevice, width: u32, height: u32, format: u32, flags: u32) -> *mut GbmBo;
    fn gbm_bo_get_plane_count(bo: *mut GbmBo) -> c_int;
    fn gbm_bo_get_fd(bo: *mut GbmBo) -> c_int;
    fn gbm_bo_get_stride_for_plane(bo: *mut GbmBo, plane: c_int) -> u32;
    fn gbm_bo_get_offset(bo: *mut GbmBo, plane: c_int) -> u32;
    fn gbm_bo_get_modifier(bo: *mut GbmBo) -> u64;
    fn gbm_bo_destroy(bo: *mut GbmBo);
}

/// A GPU's buffer allocator (one render node), used on the thread that opened it.
pub struct Device {
    device: NonNull<GbmDevice>,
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
        Ok(Self { device, _node: node })
    }

    /// A linear single-plane buffer of `width` by `height` pixels in the DRM `fourcc` format, exported as a DMA-BUF.
    ///
    /// # Errors
    /// The GPU cannot allocate it in that format, or not as one plane.
    pub fn allocate(&self, fourcc: u32, width: u32, height: u32) -> Result<Dmabuf, String> {
        // SAFETY: `device` is a live gbm_device (made in `open`, destroyed only in `Drop`); the arguments are plain
        // numbers; a null result is handled.
        let bo = unsafe { gbm_bo_create(self.device.as_ptr(), width, height, fourcc, USE_RENDERING | USE_LINEAR) };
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
                Ok(Dmabuf { fd, fourcc, modifier, width, height, stride, offset })
            }
            (planes, ..) => Err(format!("the GPU's buffer is not one exported plane ({planes} planes)")),
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: made by gbm_create_device and destroyed only here; every buffer it made was destroyed already
        // (only their DMA-BUFs, independent of the device, remain).
        unsafe { gbm_device_destroy(self.device.as_ptr()) };
    }
}

/// One plane of pixels in GPU memory: its DMA-BUF and layout. Plain data; the descriptor is this process's own.
#[derive(Debug)]
pub struct Dmabuf {
    /// The DMA-BUF.
    pub fd: OwnedFd,
    /// DRM fourcc.
    pub fourcc: u32,
    /// DRM format modifier (linear).
    pub modifier: u64,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    /// Where the first row starts.
    pub offset: u32,
}

impl Dmabuf {
    /// Another handle to the same buffer (a duplicated descriptor).
    ///
    /// # Errors
    /// No descriptor is left.
    pub fn share(&self) -> Result<Self, String> {
        let fd = self.fd.try_clone().map_err(|err| format!("the screen's buffer cannot be shared: {err}"))?;
        Ok(Self { fd, ..*self })
    }

    fn len(&self) -> usize {
        let rows = usize::try_from(u64::from(self.stride) * u64::from(self.height)).unwrap_or(usize::MAX);
        usize::try_from(self.offset).unwrap_or(usize::MAX).saturating_add(rows)
    }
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
        .set_fourcc(buffer.fourcc)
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

/// The buffer's bytes, read back into memory: `stride * height` bytes from its first row, laid out as the compositor
/// wrote them (the same bytes a shared-memory copy would have).
///
/// # Errors
/// The buffer cannot be mapped (the driver offers no CPU access to it).
pub fn read(buffer: &Dmabuf) -> Result<Vec<u8>, String> {
    let len = buffer.len();
    let start = usize::try_from(buffer.offset).unwrap_or(usize::MAX);
    if len == 0 || start >= len {
        return Err("the screen's buffer is empty".to_owned());
    }
    let fd = buffer.fd.as_raw_fd();
    // SAFETY: a new read-only shared mapping of `len` bytes of the DMA-BUF `fd` (open: `buffer` owns it); the result
    // is checked for MAP_FAILED, and the mapping is unmapped below before anything else can use it.
    let mapped = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0) };
    if mapped == libc::MAP_FAILED {
        return Err(format!("the screen's buffer cannot be read: {}", std::io::Error::last_os_error()));
    }
    sync(fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
    // SAFETY: `mapped` is the live mapping of `len` readable bytes made above, and `start < len`; the slice is copied
    // out and dropped before the mapping is unmapped.
    let bytes = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>().cast_const(), len) }[start..].to_vec();
    sync(fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
    // SAFETY: the mapping made above, `len` bytes, unmapped once; nothing refers to it any more.
    unsafe { libc::munmap(mapped, len) };
    Ok(bytes)
}

/// Tell the driver a CPU read of the mapping starts or ends (caches made coherent; a no-op where they are).
fn sync(fd: c_int, flags: u64) {
    let mut request = flags;
    // SAFETY: DMA_BUF_IOCTL_SYNC on an open DMA-BUF descriptor with a pointer to one live u64, as the kernel's
    // `struct dma_buf_sync` is; the kernel only reads it. A failure leaves the mapping readable (it only skips the
    // cache maintenance), so it is not an error here.
    let _ = unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_SYNC, (&raw mut request).cast::<c_void>()) };
}
