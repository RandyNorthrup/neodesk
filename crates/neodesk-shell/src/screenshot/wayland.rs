// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The screen's pixels and the clipboard, straight from the compositor, on a thread and connection of their own.
//!
//! Captures use wlr-screencopy (Hyprland and Sway both have it): each output is copied, without the pointer, the
//! moment the key asks for it, all outputs at once: into a buffer on the GPU when the compositor offers one and this
//! process can allocate it ([`super::gpu`]: a blit, nothing read back on the key's path), else into shared memory. A
//! window alone is copied with Hyprland's toplevel export ([`super::protocols`]), into shared memory: nothing that
//! overlaps it on screen is in its picture. The clipboard uses wlr-data-control, which a client may set without
//! having the keyboard focus (a screenshot of the whole screen shows no surface first), as `wl-copy` does: the picture
//! stays offered from this process's memory until another copy replaces it.
//!
//! While the compositor copies into a GPU buffer the kernel is asked to raise the GPU's clock for it ([`super::boost`]).
//!
//! The thread waits in `poll` on the connection and a wake-up socket, so it costs nothing while nothing is asked of
//! it. GTK's own connection is not used: its events are GTK's, and a capture must not wait for GTK's main loop.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use futures_channel::oneshot;
use nix::poll::{PollFd, PollFlags, ppoll};
use nix::sys::memfd::{MFdFlags, memfd_create};
use nix::sys::time::TimeSpec;
use nix::time::{ClockId, clock_gettime};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_seat, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use super::boost::{Booster, Queued, Work};
use super::gpu::{self, Dmabuf};
use super::pixels::{self, Buffer, Layout, Pixels, Transform};
use super::protocols::toplevel_export::{
    hyprland_toplevel_export_frame_v1::{self, HyprlandToplevelExportFrameV1},
    hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1,
};

/// The highest versions this client speaks.
const OUTPUT_VERSION: u32 = 4; // `name`: outputs are matched to GTK's monitors by it
const SCREENCOPY_VERSION: u32 = 3; // `buffer_done`, `linux_dmabuf`
const DATA_CONTROL_VERSION: u32 = 1;
const SHM_VERSION: u32 = 1;
const SEAT_VERSION: u32 = 1;
const DMABUF_VERSION: u32 = 4; // `get_default_feedback`: the compositor says which GPU it renders on
const EXPORT_VERSION: u32 = 1; // `capture_toplevel`, by the window's address
/// The in-memory file an output is copied into (its name shows only in /proc).
const COPY_FILE: &str = "neodesk-screen";
const THREAD_NAME: &str = "neodesk-screen";
/// The render nodes (one per GPU), and where the kernel lists the nodes of a device.
const DRI: &str = "/dev/dri";
const RENDER_NODE_PREFIX: &str = "renderD";
const SYS_CHAR_DEVICES: &str = "/sys/dev/char";
/// The spare buffers a copy used are replaced this long after it: past the overlay's opening.
const RESPARE: Duration = Duration::from_millis(500);
/// While a copy into a GPU buffer is awaited, the kernel is asked this often to raise the GPU's clock for it (its work
/// can be urged on only between the compositor's queueing it and the GPU's starting it), and for this long at most (a
/// compositor that never answers must not keep the thread awake; no copy has taken as long).
const URGE_EVERY: Duration = Duration::from_micros(250);
const URGE_FOR: Duration = Duration::from_millis(150);
/// Bytes a pixel, in every format the screen is copied in.
const PIXEL_BYTES: u32 = 4;
/// linux-dmabuf's version that lists the layouts it takes one by one (`modifier`, gone in version 4).
const DMABUF_LISTING_VERSION: u32 = 3;
/// The size of the buffer a first drawing of a GPU picture is rehearsed with (warm-up), pixels.
const REHEARSAL_PX: u32 = 16;
/// The DRM fourcc codes (`drm_fourcc.h`) of the 8- and 10-bit formats outputs are copied in, and their byte layout.
const FOURCCS: [(u32, Layout); 8] = [
    (fourcc(*b"XR24"), Layout::Bgrx),
    (fourcc(*b"AR24"), Layout::Bgrx),
    (fourcc(*b"XB24"), Layout::Rgbx),
    (fourcc(*b"AB24"), Layout::Rgbx),
    (fourcc(*b"XR30"), Layout::Xrgb2101010),
    (fourcc(*b"AR30"), Layout::Xrgb2101010),
    (fourcc(*b"XB30"), Layout::Xbgr2101010),
    (fourcc(*b"AB30"), Layout::Xbgr2101010),
];

const fn fourcc(code: [u8; 4]) -> u32 {
    u32::from_le_bytes(code)
}

/// The byte layout of the DRM format `code` (None: a format this process does not read).
#[must_use]
pub fn layout_of_fourcc(code: u32) -> Option<Layout> {
    FOURCCS.iter().find(|(c, _)| *c == code).map(|(_, layout)| *layout)
}

/// A picture as the compositor copied it.
pub enum Picture {
    /// In memory, rows top to bottom as shown.
    Memory {
        /// The pixels.
        pixels: Pixels,
        /// They are red first (RGBX) as the compositor wrote them, not BGRX.
        red_first: bool,
    },
    /// In a buffer on the GPU, rows top to bottom as shown (only an upright copy is kept there); read back only to
    /// be saved ([`read_back`]).
    Gpu {
        /// The buffer.
        buffer: Dmabuf,
        /// How its pixels' bytes are laid out.
        layout: Layout,
    },
}

impl Picture {
    /// Its width and height in pixels, as shown.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        match self {
            Self::Memory { pixels, .. } => (pixels.width, pixels.height),
            Self::Gpu { buffer, .. } => (buffer.width, buffer.height),
        }
    }
}

/// The pixels of a GPU picture, read back into memory (on the save worker: it takes a few milliseconds).
///
/// # Errors
/// The buffer cannot be read, or its bytes are not the picture it says.
pub fn read_back(buffer: &Dmabuf, layout: Layout) -> Result<(Pixels, bool), String> {
    read_gpu(buffer, layout, false)
}

fn read_gpu(buffer: &Dmabuf, layout: Layout, y_invert: bool) -> Result<(Pixels, bool), String> {
    let raw = gpu::read(buffer)?;
    let (width, height, stride) = (buffer.width, buffer.height, buffer.width * PIXEL_BYTES);
    pixels::shown(raw, Buffer { width, height, stride, layout, y_invert, transform: Transform::default() })
}

/// One output's picture, as it was shown (or one window's).
pub struct Shot {
    /// The output's name (eDP-1), or the window's address.
    pub output: String,
    /// Its pixels.
    pub picture: Picture,
}

/// Why a window was not copied alone.
#[derive(Debug, PartialEq, Eq)]
pub enum WindowCopy {
    /// The compositor cannot copy a window alone (it is not Hyprland).
    Unsupported,
    /// It tried and could not (the window went away); why.
    Failed(String),
}

enum Reply {
    Screen(oneshot::Sender<Result<Vec<Shot>, String>>),
    Window(oneshot::Sender<Result<Shot, WindowCopy>>),
}

enum Command {
    Capture(oneshot::Sender<Result<Vec<Shot>, String>>),
    CaptureWindow { handle: Result<u32, String>, reply: oneshot::Sender<Result<Shot, WindowCopy>> },
    Rehearsal(oneshot::Sender<Option<Dmabuf>>),
    RefuseGpu,
    Offer { id: u64, mime: String, data: glib::Bytes },
    Withdraw(u64),
}

/// The connection's thread, asked through a channel.
pub struct Client {
    commands: mpsc::Sender<Command>,
    wake: UnixStream,
    /// Cleared when the thread ends (the compositor closed the connection): a new client is then made.
    alive: Arc<AtomicBool>,
    /// How many outputs have a spare buffer ready.
    spares: Arc<AtomicUsize>,
    /// How many copies the GPU's clock was raised for.
    urged: Arc<AtomicUsize>,
}

/// Clears the thread's `alive` flag when the thread ends, however it ends.
struct Ending(Arc<AtomicBool>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The handle Hyprland's toplevel export names a window by: the low 32 bits of its address.
#[must_use]
pub fn window_handle(address: &str) -> Option<u32> {
    let digits = address.strip_prefix("0x").unwrap_or(address);
    let value = u64::from_str_radix(digits, 16).ok()?;
    u32::try_from(value & u64::from(u32::MAX)).ok()
}

impl Client {
    /// Start the thread and connect (`WAYLAND_DISPLAY`); nothing is captured until asked. `shown` is what the pictures'
    /// drawer takes (DRM fourccs and modifiers).
    ///
    /// # Errors
    /// The thread or its wake-up socket could not be made.
    pub fn start(shown: Vec<(u32, u64)>) -> Result<Self, String> {
        let (wake, woken) = UnixStream::pair().map_err(|err| format!("no wake-up socket: {err}"))?;
        woken.set_nonblocking(true).map_err(|err| err.to_string())?;
        let (commands, received) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let ending = Ending(Arc::clone(&alive));
        let spares = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&spares);
        let urged = Arc::new(AtomicUsize::new(0));
        let urged_counted = Arc::clone(&urged);
        std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                let _ending = ending;
                run(&received, &woken, State { shown, counted, urged: urged_counted, ..State::default() });
            })
            .map_err(|err| format!("no capture thread: {err}"))?;
        Ok(Self { commands, wake, alive, spares, urged })
    }

    /// Whether its thread and connection are still there.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// How many outputs have a spare buffer ready for their next copy.
    #[must_use]
    pub fn spares(&self) -> usize {
        self.spares.load(Ordering::SeqCst)
    }

    /// How many copies were seen queued while the kernel was asked to raise the GPU's clock for them.
    #[must_use]
    pub fn urged(&self) -> usize {
        self.urged.load(Ordering::SeqCst)
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.commands.send(command).map_err(|_| "the connection to the compositor is gone".to_owned())?;
        (&self.wake).write_all(&[1]).map_err(|err| format!("the capture thread cannot be woken: {err}"))
    }

    /// Copy every output now; the pictures.
    ///
    /// # Errors
    /// Why there are none: no connection, no screencopy, an output that could not be copied.
    pub fn capture(&self) -> impl Future<Output = Result<Vec<Shot>, String>> + use<> {
        let (reply, answer) = oneshot::channel();
        let sent = self.send(Command::Capture(reply));
        async move {
            sent?;
            answer.await.unwrap_or_else(|_| Err("the connection to the compositor is gone".to_owned()))
        }
    }

    /// Copy the window Hyprland calls `address` (`0x55d1…`, as `hyprctl clients` gives it) alone, as it is now.
    ///
    /// # Errors
    /// The compositor cannot copy a window alone, or could not copy this one.
    pub fn capture_window(&self, address: &str) -> impl Future<Output = Result<Shot, WindowCopy>> + use<> {
        let (reply, answer) = oneshot::channel();
        // a name that is no address is refused by the thread, once it knows the compositor copies windows at all
        let handle = window_handle(address).ok_or_else(|| format!("{address} is not a window's address"));
        let sent = self.send(Command::CaptureWindow { handle, reply }).map_err(WindowCopy::Failed);
        async move {
            sent?;
            answer
                .await
                .unwrap_or_else(|_| Err(WindowCopy::Failed("the connection to the compositor is gone".to_owned())))
        }
    }

    /// A small buffer on the GPU to rehearse drawing a GPU picture with (None: pictures are copied into memory).
    pub fn rehearsal(&self) -> impl Future<Output = Option<Dmabuf>> + use<> {
        let (reply, answer) = oneshot::channel();
        let sent = self.send(Command::Rehearsal(reply)).is_ok();
        async move { if sent { answer.await.ok().flatten() } else { None } }
    }

    /// Copy into memory from now on: GTK could not show a GPU buffer.
    pub fn refuse_gpu(&self) {
        let _ = self.send(Command::RefuseGpu); // no thread: the next one starts afresh
    }

    /// Put `data` (of type `mime`) on the clipboard, in place of whatever is there; `id` names it for
    /// [`Client::withdraw`].
    ///
    /// # Errors
    /// The thread has ended (the compositor went away).
    pub fn offer(&self, id: u64, mime: &str, data: glib::Bytes) -> Result<(), String> {
        self.send(Command::Offer { id, mime: mime.to_owned(), data })
    }

    /// Take offer `id` off the clipboard, if it is still what the clipboard holds (the screenshot was discarded).
    pub fn withdraw(&self, id: u64) {
        let _ = self.send(Command::Withdraw(id)); // no thread: nothing of ours is on the clipboard
    }
}

struct Output {
    global: u32,
    proxy: wl_output::WlOutput,
    name: String,
    transform: Transform,
    /// Its mode, in pixels.
    size: Option<(u32, u32)>,
    /// A buffer ready for its next copy (a key does not wait for 16 MB to be allocated: 2 to 12 ms).
    spare: Option<Spare>,
}

/// A GPU buffer ready for an output's next copy.
struct Spare {
    buffer: Dmabuf,
    layout: Layout,
    /// What the compositor made of it (None until it has).
    made: Option<wl_buffer::WlBuffer>,
}

impl Spare {
    fn fits(&self, code: u32, width: u32, height: u32) -> bool {
        (self.buffer.fourcc, self.buffer.width, self.buffer.height) == (code, width, height)
    }

    fn destroy(self) {
        if let Some(made) = self.made {
            made.destroy();
        }
    }
}

/// Which buffer the compositor is asked to make a `wl_buffer` of: a copy's, or an output's spare.
#[derive(Clone, Copy)]
enum Making {
    Copy(u64),
    Spare(u32),
}

/// What is being copied: an output (wlr-screencopy) or one window (Hyprland's toplevel export).
enum Source {
    Output(ZwlrScreencopyFrameV1),
    Window(HyprlandToplevelExportFrameV1),
}

impl Source {
    fn copy(&self, buffer: &wl_buffer::WlBuffer) {
        match self {
            Self::Output(frame) => frame.copy(buffer),
            Self::Window(frame) => frame.copy(buffer, 1), // 1: as it is now, not at its next change
        }
    }

    fn destroy(&self) {
        match self {
            Self::Output(frame) => frame.destroy(),
            Self::Window(frame) => frame.destroy(),
        }
    }
}

/// Where a copy goes.
enum Target {
    Shared(File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer),
    /// A GPU buffer; its `wl_buffer` once the compositor has made one of it.
    Gpu(Dmabuf, Layout, Option<wl_buffer::WlBuffer>),
}

impl Target {
    fn destroy(self) {
        match self {
            Self::Shared(_, pool, buffer) => {
                buffer.destroy();
                pool.destroy();
            }
            Self::Gpu(_, _, buffer) => {
                if let Some(buffer) = buffer {
                    buffer.destroy();
                }
            }
        }
    }
}

/// One output (or window) being copied.
struct Copying {
    output: String,
    transform: Transform,
    frame: Source,
    /// What the compositor offers: shared memory (layout, width, height, stride) and a GPU buffer (fourcc, width,
    /// height).
    offered: Option<(Layout, u32, u32, u32)>,
    offered_gpu: Option<(u32, u32, u32)>,
    memory: Option<Target>,
    y_invert: bool,
    result: Option<Result<Picture, String>>,
    /// When it was asked for (`NEODESK_TRACE` logs how long each step took).
    asked: Instant,
    /// The compositor's work on it while the GPU's clock is being raised for that (i915 only).
    urging: Option<Urging>,
}

/// A copy the GPU is being urged on with.
struct Urging {
    work: Work,
    until: Instant,
    /// Its work has been seen queued.
    queued: bool,
}

struct Capture {
    reply: Reply,
    frames: Vec<u64>,
}

struct Offered {
    id: u64,
    source: ZwlrDataControlSourceV1,
    mime: String,
    data: glib::Bytes,
}

#[derive(Default)]
struct State {
    shm: Option<wl_shm::WlShm>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    screencopy_version: u32,
    export: Option<HyprlandToplevelExportManagerV1>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    /// The layouts the compositor takes, and those the pictures' drawer does (fourcc, modifier).
    taken: Vec<(u32, u64)>,
    shown: Vec<(u32, u64)>,
    /// The format outputs were last copied in (None before the first copy).
    code: Option<u32>,
    /// The device the compositor renders on (`dev_t`), from linux-dmabuf's feedback.
    main_device: Option<u64>,
    /// Where GPU buffers are allocated (None: every copy goes to shared memory).
    gpu: Option<gpu::Device>,
    /// What raises the GPU's clock for a copy (None: its driver offers no way).
    booster: Option<Booster>,
    data_control: Option<ZwlrDataControlManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    device: Option<ZwlrDataControlDeviceV1>,
    outputs: Vec<Output>,
    copying: HashMap<u64, Copying>,
    captures: Vec<Capture>,
    offered: Option<Offered>,
    /// Offers of the clipboard announced to this client: the current one, until another replaces it.
    offers: Vec<ZwlrDataControlOfferV1>,
    next_frame: u64,
    /// Where the spare buffers ready are counted.
    counted: Arc<AtomicUsize>,
    /// Where the copies urged on are counted.
    urged: Arc<AtomicUsize>,
    /// When the spare buffers used are replaced.
    respare_at: Option<Instant>,
}

fn run(commands: &mpsc::Receiver<Command>, woken: &UnixStream, mut state: State) {
    let session = Connection::connect_to_env().map_err(|err| format!("cannot reach the compositor: {err}")).and_then(
        |connection| {
            let mut queue = connection.new_event_queue();
            connection.display().get_registry(&queue.handle(), ());
            // the globals, then what the outputs say about themselves (their names) and the GPU the compositor uses
            for _ in 0..2 {
                queue.roundtrip(&mut state).map_err(|err| format!("the compositor did not answer: {err}"))?;
            }
            state.data_device(&queue.handle());
            state.open_gpu();
            state.make_spares(&queue.handle());
            Ok((connection, queue, state))
        },
    );
    match session {
        Ok((connection, mut queue, mut state)) => serve(&connection, &mut queue, &mut state, commands, woken),
        Err(problem) => refuse(&problem, commands),
    }
}

/// Without a connection: the captures already asked for say why, and the thread ends (the next key makes a new
/// connection: the compositor may not have been ready).
fn refuse(problem: &str, commands: &mpsc::Receiver<Command>) {
    crate::screenshot::warn(problem);
    while let Ok(command) = commands.try_recv() {
        match command {
            Command::Capture(reply) => drop(reply.send(Err(problem.to_owned()))),
            Command::CaptureWindow { reply, .. } => drop(reply.send(Err(WindowCopy::Failed(problem.to_owned())))),
            Command::Rehearsal(_) | Command::RefuseGpu | Command::Offer { .. } | Command::Withdraw(_) => {}
        }
    }
}

/// With `NEODESK_TRACE`, log how long after it was asked for `copying` reached `step` (this thread has no key).
fn trace_step(copying: &Copying, step: &str) {
    if crate::trace::enabled() {
        let ms = copying.asked.elapsed().as_secs_f64() * 1000.0;
        glib::g_message!("neodesk-shell", "trace screenshot {}: {step} after {ms:.1} ms", copying.output);
    }
}

/// With `NEODESK_TRACE`, log when the compositor says it began the copy (the time its `ready` carries): the redraw and
/// the output's commit before it, its drawing and the GPU's work after it.
fn trace_began(copying: &Copying, stamp: Duration) {
    if !crate::trace::enabled() {
        return;
    }
    let (asked, now) = (copying.asked.elapsed(), clock_gettime(ClockId::CLOCK_MONOTONIC).map(Duration::from));
    let began = now.ok().and_then(|now| began_after(asked, now, stamp));
    let output = &copying.output;
    match began.map(|began| began.as_secs_f64() * 1000.0) {
        Some(ms) => {
            glib::g_message!(
                "neodesk-shell",
                "trace screenshot {output}: the compositor began its copy after {ms:.1} ms"
            );
        }
        None => {
            glib::g_message!("neodesk-shell", "trace screenshot {output}: the compositor's time is on another clock");
        }
    }
}

/// How long after the copy was asked for (`asked` ago) a `stamp` on the monotonic clock, where it is `now`, lies. None
/// when it does not lie between the two: the compositor's clock is another one (the protocol does not name it).
fn began_after(asked: Duration, now: Duration, stamp: Duration) -> Option<Duration> {
    asked.checked_sub(now.checked_sub(stamp)?)
}

/// The time a `ready` event carries.
fn stamp((sec_hi, sec_lo, nsec): (u32, u32, u32)) -> Duration {
    let seconds = Duration::from_secs((u64::from(sec_hi) << 32) | u64::from(sec_lo));
    seconds.saturating_add(Duration::from_nanos(u64::from(nsec))) // whatever the compositor sends
}

/// Whether `problem` ends the connection. "Would block" does not: a read woken with nothing whole to read yet (it
/// came on Hyprland, between two captures, and ended the connection when taken for an error), or a full socket.
fn ended(problem: &WaylandError) -> bool {
    !matches!(problem, WaylandError::Io(err) if err.kind() == std::io::ErrorKind::WouldBlock)
}

/// How long to wait for `at` (for ever when there is nothing to wait for).
fn until(at: Option<Instant>) -> Option<TimeSpec> {
    at.map(|at| TimeSpec::from_duration(at.saturating_duration_since(Instant::now())))
}

fn drain(woken: &UnixStream) {
    let mut bytes = [0u8; 64];
    while matches!((&*woken).read(&mut bytes), Ok(read) if read > 0) {}
}

fn serve(
    connection: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
    commands: &mpsc::Receiver<Command>,
    woken: &UnixStream,
) {
    let handle = queue.handle();
    loop {
        if let Err(problem) = queue.dispatch_pending(state) {
            return state.broke(&problem.to_string());
        }
        if state.respare_at.is_some_and(|at| at <= Instant::now()) {
            state.respare_at = None;
            state.make_spares(&handle);
        }
        let urge_at = state.urge();
        let ready = state.outputs.iter().filter(|o| o.spare.as_ref().is_some_and(|s| s.made.is_some())).count();
        state.counted.store(ready, Ordering::SeqCst);
        match connection.flush() {
            Err(problem) if ended(&problem) => return state.broke(&problem.to_string()),
            _ => {} // sent, or the socket is full for now: the rest goes on the next turn
        }
        if let Some(guard) = queue.prepare_read() {
            let mut fds =
                [PollFd::new(guard.connection_fd(), PollFlags::POLLIN), PollFd::new(woken.as_fd(), PollFlags::POLLIN)];
            let wake_at = state.respare_at.into_iter().chain(urge_at).min();
            if ppoll(&mut fds, until(wake_at), None).is_err() {
                continue; // a signal: look again
            }
            let readable = fds[0].revents().is_some_and(|r| !r.is_empty());
            if readable
                && let Err(problem) = guard.read()
                && ended(&problem)
            {
                return state.broke(&problem.to_string());
            }
        }
        drain(woken);
        loop {
            match commands.try_recv() {
                Ok(command) => state.obey(command, &handle),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }
}

/// Say once in the journal why pictures are copied into memory and not kept on the GPU.
fn warn_gpu(problem: &str) {
    crate::screenshot::warn(&format!("the screen is copied into memory, not on the GPU: {problem}"));
}

/// The render node of the GPU whose device number is `device` (a primary or a render node's), else the first
/// render node there is.
fn render_node(device: Option<u64>) -> Option<PathBuf> {
    let of_device = device.and_then(|dev| {
        let (major, minor) = (nix::sys::stat::major(dev), nix::sys::stat::minor(dev));
        let listed = Path::new(SYS_CHAR_DEVICES).join(format!("{major}:{minor}")).join("device").join("drm");
        let mut nodes: Vec<String> = std::fs::read_dir(listed)
            .ok()?
            .filter_map(|entry| entry.ok().and_then(|e| e.file_name().into_string().ok()))
            .filter(|name| name.starts_with(RENDER_NODE_PREFIX))
            .collect();
        nodes.sort();
        nodes.first().map(|name| Path::new(DRI).join(name))
    });
    of_device.or_else(|| {
        let mut nodes: Vec<PathBuf> = std::fs::read_dir(DRI)
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(RENDER_NODE_PREFIX))
                    && std::fs::metadata(path).is_ok_and(|m| m.file_type().is_char_device() && m.rdev() != 0)
            })
            .collect();
        nodes.sort();
        nodes.into_iter().next()
    })
}

impl State {
    fn data_device(&mut self, handle: &QueueHandle<Self>) {
        if self.device.is_none()
            && let (Some(manager), Some(seat)) = (&self.data_control, &self.seat)
        {
            self.device = Some(manager.get_data_device(seat, handle, ()));
        }
    }

    /// Ready to allocate GPU buffers, when the compositor takes them (linux-dmabuf) and the GPU it renders on is here.
    fn open_gpu(&mut self) {
        if self.dmabuf.is_none() || self.gpu.is_some() {
            return;
        }
        let Some(node) = render_node(self.main_device) else { return warn_gpu("no render node") };
        match gpu::Device::open(&node) {
            Ok(device) => {
                self.gpu = Some(device);
                self.booster = Booster::open(&node);
            }
            Err(problem) => warn_gpu(&problem),
        }
    }

    fn obey(&mut self, command: Command, handle: &QueueHandle<Self>) {
        match command {
            Command::Capture(reply) => self.start_capture(reply, handle),
            Command::CaptureWindow { handle: window, reply } => self.start_window(window, reply, handle),
            Command::Rehearsal(reply) => {
                let buffer = self.gpu.as_ref().and_then(|device| {
                    let modifiers = self.modifiers(FOURCCS[0].0);
                    device
                        .allocate(FOURCCS[0].0, &modifiers, REHEARSAL_PX, REHEARSAL_PX)
                        .map_err(|err| warn_gpu(&err))
                        .ok()
                });
                drop(reply.send(buffer));
            }
            Command::RefuseGpu => self.no_gpu(),
            Command::Offer { id, mime, data } => self.offer(id, mime, data, handle),
            Command::Withdraw(id) => {
                if self.offered.as_ref().is_some_and(|o| o.id == id) {
                    if let Some(device) = &self.device {
                        device.set_selection(None);
                    }
                    if let Some(offered) = self.offered.take() {
                        offered.source.destroy();
                    }
                }
            }
        }
    }

    fn copying(output: String, transform: Transform, frame: Source) -> Copying {
        Copying {
            asked: Instant::now(),
            output,
            transform,
            frame,
            offered: None,
            offered_gpu: None,
            memory: None,
            y_invert: false,
            result: None,
            urging: None,
        }
    }

    /// The compositor was asked to copy into `buffer`: its work there is urged on from now.
    fn urging(&self, buffer: &Dmabuf) -> Option<Urging> {
        let work = self.booster.as_ref()?.work(buffer.fd.as_fd())?;
        Some(Urging { work, until: Instant::now() + URGE_FOR, queued: false })
    }

    /// Urge on every copy the compositor is at; when to look again (None: there is none, nothing is waited for).
    ///
    /// Costs one look a copy (no wait, nothing submitted). A copy is urged until its work has been seen queued and
    /// done, the compositor has answered or [`URGE_FOR`] is over.
    fn urge(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut any = false;
        for copying in self.copying.values_mut() {
            let Some(urging) = &mut copying.urging else { continue };
            let over = match urging.work.urge() {
                Queued::Unfinished => {
                    if !urging.queued {
                        urging.queued = true;
                        self.urged.fetch_add(1, Ordering::SeqCst);
                        trace_step(copying, "the GPU urged on");
                    }
                    false
                }
                Queued::Nothing => urging.queued,
                Queued::Unknown => true,
            };
            let Some(urging) = &copying.urging else { continue };
            if over || now >= urging.until {
                copying.urging = None;
            } else {
                any = true;
            }
        }
        any.then(|| now + URGE_EVERY)
    }

    fn start_capture(&mut self, reply: oneshot::Sender<Result<Vec<Shot>, String>>, handle: &QueueHandle<Self>) {
        let Some(manager) = &self.screencopy else {
            drop(reply.send(Err("the compositor cannot copy the screen (no wlr-screencopy)".to_owned())));
            return;
        };
        let named: Vec<&Output> = self.outputs.iter().filter(|o| !o.name.is_empty()).collect();
        if named.is_empty() {
            drop(reply.send(Err("the compositor names no outputs (wl_output 4)".to_owned())));
            return;
        }
        let mut frames = Vec::new();
        for output in named {
            let key = self.next_frame;
            self.next_frame += 1;
            let frame = manager.capture_output(0, &output.proxy, handle, key); // 0: without the pointer
            self.copying.insert(key, Self::copying(output.name.clone(), output.transform, Source::Output(frame)));
            frames.push(key);
        }
        for key in &frames {
            self.copy_early(*key);
        }
        self.captures.push(Capture { reply: Reply::Screen(reply), frames });
    }

    fn start_window(
        &mut self,
        window: Result<u32, String>,
        reply: oneshot::Sender<Result<Shot, WindowCopy>>,
        handle: &QueueHandle<Self>,
    ) {
        let Some(manager) = &self.export else {
            drop(reply.send(Err(WindowCopy::Unsupported)));
            return;
        };
        let window = match window {
            Ok(window) => window,
            Err(problem) => {
                drop(reply.send(Err(WindowCopy::Failed(problem))));
                return;
            }
        };
        let key = self.next_frame;
        self.next_frame += 1;
        let frame = manager.capture_toplevel(0, window, handle, key); // 0: without the pointer
        self.copying.insert(key, Self::copying(format!("{window:#x}"), Transform::default(), Source::Window(frame)));
        self.captures.push(Capture { reply: Reply::Window(reply), frames: vec![key] });
    }

    fn offer(&mut self, id: u64, mime: String, data: glib::Bytes, handle: &QueueHandle<Self>) {
        let (Some(manager), Some(device)) = (&self.data_control, &self.device) else {
            crate::screenshot::warn("the picture is not on the clipboard: the compositor has no wlr-data-control");
            return;
        };
        let source = manager.create_data_source(handle, ());
        source.offer(mime.clone());
        device.set_selection(Some(&source));
        if let Some(previous) = self.offered.replace(Offered { id, source, mime, data }) {
            previous.source.destroy();
        }
    }

    /// The layouts both the compositor and the pictures' drawer take for `code`.
    fn modifiers(&self, code: u32) -> Vec<u64> {
        self.taken
            .iter()
            .filter(|(c, m)| *c == code && self.shown.contains(&(gpu::opaque(*c), *m)))
            .map(|(_, modifier)| *modifier)
            .collect()
    }

    /// Copy into shared memory from now on.
    fn no_gpu(&mut self) {
        self.gpu = None;
        for output in &mut self.outputs {
            if let Some(spare) = output.spare.take() {
                spare.destroy();
            }
        }
    }

    /// Allocate a buffer and ask the compositor to make a `wl_buffer` of it.
    fn gpu_buffer(
        &self,
        code: u32,
        (width, height): (u32, u32),
        making: Making,
        handle: &QueueHandle<Self>,
    ) -> Option<(Dmabuf, Layout)> {
        let (device, dmabuf, layout) = (self.gpu.as_ref()?, self.dmabuf.as_ref()?, layout_of_fourcc(code)?);
        let int = |v: u32| i32::try_from(v).ok();
        let (w, h) = (int(width)?, int(height)?);
        let buffer =
            device.allocate(code, &self.modifiers(code), width, height).map_err(|problem| warn_gpu(&problem)).ok()?;
        let params = dmabuf.create_params(handle, making);
        #[allow(clippy::cast_possible_truncation)] // the modifier's two halves, as the protocol sends it
        let (high, low) = ((buffer.modifier >> 32) as u32, buffer.modifier as u32);
        params.add(buffer.fd.as_fd(), 0, buffer.offset, buffer.stride, high, low);
        params.create(w, h, code, zwp_linux_buffer_params_v1::Flags::empty());
        Some((buffer, layout))
    }

    /// Each upright output gets a spare buffer of its size in the format outputs are copied in (before any copy, the one
    /// the compositor usually offers); one that no longer fits goes.
    fn make_spares(&mut self, handle: &QueueHandle<Self>) {
        if self.gpu.is_none() {
            return;
        }
        // Hyprland offers its monitors' format with alpha first; wlroots the output's own, without
        let usual = if self.export.is_some() { fourcc(*b"AR24") } else { fourcc(*b"XR24") };
        let code = self.code.unwrap_or(usual);
        for index in 0..self.outputs.len() {
            let output = &self.outputs[index];
            let size = output.size.filter(|_| output.transform == Transform::default());
            if output.spare.as_ref().is_some_and(|s| size.is_some_and(|(w, h)| s.fits(code, w, h))) {
                continue;
            }
            if let Some(stale) = self.outputs[index].spare.take() {
                stale.destroy();
            }
            let Some(size) = size else { continue };
            let making = Making::Spare(self.outputs[index].global);
            let made = self.gpu_buffer(code, size, making, handle);
            self.outputs[index].spare = made.map(|(buffer, layout)| Spare { buffer, layout, made: None });
        }
    }

    /// Allocate where the copy goes once the compositor has said what it offers: a GPU buffer for an output shown
    /// upright when one can be made, else shared memory.
    fn allocate(&mut self, key: u64, handle: &QueueHandle<Self>) {
        let Some(copying) = self.copying.get(&key) else { return };
        if copying.memory.is_some() {
            return;
        }
        let on_gpu = matches!(copying.frame, Source::Output(_)) && copying.transform == Transform::default();
        let offered = copying.offered_gpu.filter(|_| on_gpu && self.gpu.is_some());
        let Some((code, width, height)) = offered else { return self.allocate_shared(key, handle) };
        self.code = Some(code);
        let name = copying.output.clone();
        let spare = self
            .outputs
            .iter_mut()
            .find(|o| o.name == name)
            .and_then(|o| o.spare.take_if(|s| s.made.is_some() && s.fits(code, width, height)));
        if let Some(Spare { buffer, layout, made: Some(made) }) = spare {
            let urging = self.urging(&buffer);
            if let Some(copying) = self.copying.get_mut(&key) {
                copying.frame.copy(&made);
                copying.urging = urging;
                copying.memory = Some(Target::Gpu(buffer, layout, Some(made)));
                trace_step(copying, &format!("copy into the spare asked ({layout:?} {width}x{height})"));
            }
            return;
        }
        match self.gpu_buffer(code, (width, height), Making::Copy(key), handle) {
            Some((buffer, layout)) => {
                if let Some(copying) = self.copying.get_mut(&key) {
                    trace_step(copying, &format!("GPU buffer made ({layout:?} {width}x{height})"));
                    copying.memory = Some(Target::Gpu(buffer, layout, None));
                }
            }
            None => self.allocate_shared(key, handle),
        }
    }

    /// On Hyprland, ask for the copy into the output's spare with the capture itself, not once the compositor has said
    /// what it offers (a turn of its main loop: 0.5 to 10 ms live). Only once a copy has shown the format, and never
    /// elsewhere: Hyprland answers a buffer that no longer fits with `failed` (and the copy is made again), where
    /// wlroots ends the connection.
    fn copy_early(&mut self, key: u64) {
        let (Some(code), Some(_)) = (self.code, &self.export) else { return };
        let Some(copying) = self.copying.get(&key).filter(|c| c.transform == Transform::default()) else { return };
        let name = copying.output.as_str();
        let Some(output) = self.outputs.iter_mut().find(|o| o.name == name) else { return };
        let size = output.size;
        let fits = |s: &Spare| s.made.is_some() && size.is_some_and(|(w, h)| s.fits(code, w, h));
        let Some(Spare { buffer, layout, made: Some(made) }) = output.spare.take_if(|s| fits(s)) else { return };
        let urging = self.urging(&buffer);
        if let Some(copying) = self.copying.get_mut(&key) {
            copying.frame.copy(&made);
            copying.urging = urging;
            copying.memory = Some(Target::Gpu(buffer, layout, Some(made)));
            trace_step(copying, &format!("copy into the spare asked at once ({layout:?})"));
        }
    }

    /// The compositor could not copy: into a GPU buffer, the output is copied again into shared memory (and every
    /// later copy goes there); otherwise the capture fails.
    fn failed(&mut self, key: u64, handle: &QueueHandle<Self>) {
        let again = self.copying.get(&key).and_then(|copying| match (&copying.memory, &copying.frame) {
            (Some(Target::Gpu(..)), Source::Output(_)) => {
                self.outputs.iter().find(|o| o.name == copying.output).map(|o| o.proxy.clone())
            }
            _ => None,
        });
        let (Some(output), Some(manager)) = (again, self.screencopy.clone()) else {
            return self.finish(key, Err("the compositor could not copy it".to_owned()));
        };
        if self.copying.get(&key).is_some_and(|c| c.offered_gpu.is_some_and(|o| !fits_offer(c, o))) {
            self.code = None; // the output's format or size changed under the spare: it is made again as offered
        } else {
            warn_gpu("the compositor could not copy into the GPU's buffer");
            self.no_gpu();
        }
        if let Some(copying) = self.copying.get_mut(&key) {
            copying.frame.destroy();
            copying.urging = None;
            if let Some(memory) = copying.memory.take() {
                memory.destroy();
            }
            copying.frame = Source::Output(manager.capture_output(0, &output, handle, key));
            copying.offered = None;
            copying.offered_gpu = None;
            copying.y_invert = false;
        }
    }

    /// The GPU buffer was taken by the compositor as `buffer`: copy into it.
    fn gpu_buffer_made(&mut self, key: u64, buffer: wl_buffer::WlBuffer) {
        let urging = self.copying.get(&key).and_then(|copying| match &copying.memory {
            Some(Target::Gpu(memory, ..)) => self.urging(memory),
            _ => None,
        });
        let Some(copying) = self.copying.get_mut(&key) else {
            buffer.destroy();
            return;
        };
        if let Some(Target::Gpu(_, _, made)) = &mut copying.memory {
            copying.frame.copy(&buffer);
            copying.urging = urging;
            *made = Some(buffer);
            trace_step(copying, "GPU buffer taken, copy asked");
        } else {
            buffer.destroy();
        }
    }

    /// The compositor took the spare of the output called `global` as `buffer`.
    fn spare_made(&mut self, global: u32, buffer: wl_buffer::WlBuffer) {
        let spare = self.outputs.iter_mut().find(|o| o.global == global).and_then(|o| o.spare.as_mut());
        match spare.filter(|s| s.made.is_none()) {
            Some(spare) => spare.made = Some(buffer),
            None => buffer.destroy(), // the output went, or its spare was replaced
        }
    }

    /// The compositor would not take the GPU buffer: this copy, and every later one, goes into shared memory.
    fn gpu_buffer_refused(&mut self, key: u64, handle: &QueueHandle<Self>) {
        warn_gpu("the compositor did not take the GPU's buffer");
        self.no_gpu();
        if let Some(copying) = self.copying.get_mut(&key) {
            copying.memory = None;
        }
        self.allocate_shared(key, handle);
    }

    fn allocate_shared(&mut self, key: u64, handle: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else { return self.finish(key, Err("no shared memory (wl_shm)".to_owned())) };
        let Some(copying) = self.copying.get_mut(&key) else { return };
        let Some((layout, width, height, stride)) = copying.offered else {
            return self.finish(key, Err("the compositor offers no pixel format NeoDesk reads".to_owned()));
        };
        let made = (|| -> Result<_, String> {
            let size = u64::from(stride) * u64::from(height);
            let fd: OwnedFd = memfd_create(COPY_FILE, MFdFlags::MFD_CLOEXEC).map_err(|err| err.to_string())?;
            let file = File::from(fd);
            file.set_len(size).map_err(|err| err.to_string())?;
            let pool_size = i32::try_from(size).map_err(|_| "the output is too large to copy".to_owned())?;
            let pool = shm.create_pool(file.as_fd(), pool_size, handle, ());
            let format = match layout {
                Layout::Bgrx => wl_shm::Format::Xrgb8888,
                Layout::Rgbx => wl_shm::Format::Xbgr8888,
                Layout::Xrgb2101010 => wl_shm::Format::Xrgb2101010,
                Layout::Xbgr2101010 => wl_shm::Format::Xbgr2101010,
            };
            let int = |v: u32| i32::try_from(v).map_err(|_| "the output is too large to copy".to_owned());
            let buffer = pool.create_buffer(0, int(width)?, int(height)?, int(stride)?, format, handle, ());
            Ok(Target::Shared(file, pool, buffer))
        })();
        match made {
            Ok(memory) => {
                if let Target::Shared(_, _, buffer) = &memory {
                    copying.frame.copy(buffer);
                }
                trace_step(copying, &format!("buffer offered ({layout:?} {width}x{height}), copy asked"));
                copying.memory = Some(memory);
            }
            Err(problem) => self.finish(key, Err(format!("cannot copy the screen: {problem}"))),
        }
    }

    fn ready(&mut self, key: u64) {
        let Some(copying) = self.copying.get_mut(&key) else { return };
        copying.urging = None;
        trace_step(copying, "copied by the compositor");
        let result = match copying.memory.take() {
            Some(Target::Gpu(buffer, layout, made)) => {
                if let Some(made) = made {
                    made.destroy();
                }
                if copying.y_invert {
                    // upside down: read back now and put upright (no compositor this process knows does this)
                    read_gpu(&buffer, layout, true).map(|(pixels, red_first)| Picture::Memory { pixels, red_first })
                } else {
                    Ok(Picture::Gpu { buffer, layout })
                }
            }
            Some(Target::Shared(file, pool, buffer)) => {
                let read = read_shared(&file, copying);
                buffer.destroy();
                pool.destroy();
                read.map(|(pixels, red_first)| Picture::Memory { pixels, red_first })
            }
            None => Err("the compositor copied without a buffer".to_owned()),
        };
        trace_step(copying, "read and put upright");
        self.finish(key, result);
    }

    fn finish(&mut self, key: u64, result: Result<Picture, String>) {
        if let Some(copying) = self.copying.get_mut(&key) {
            if copying.result.is_none() {
                copying.result = Some(result);
            }
            copying.frame.destroy();
            copying.urging = None;
            if let Some(memory) = copying.memory.take() {
                memory.destroy();
            }
        }
        self.answer_finished();
    }

    /// Answer every capture whose outputs are all done.
    fn answer_finished(&mut self) {
        let done = |capture: &Capture, copying: &HashMap<u64, Copying>| {
            capture.frames.iter().all(|key| copying.get(key).is_some_and(|c| c.result.is_some()))
        };
        while let Some(index) = self.captures.iter().position(|c| done(c, &self.copying)) {
            let capture = self.captures.remove(index);
            let mut shots = Vec::new();
            let mut problem = None;
            for key in capture.frames {
                match self.copying.remove(&key).and_then(|c| c.result.map(|r| (c.output, r))) {
                    Some((output, Ok(picture))) => shots.push(Shot { output, picture }),
                    Some((output, Err(err))) => problem = Some(format!("{output}: {err}")),
                    None => {}
                }
            }
            match capture.reply {
                Reply::Screen(reply) => {
                    drop(reply.send(problem.map_or(Ok(shots), Err)));
                    self.respare_at = Some(Instant::now() + RESPARE); // not while the overlay is being drawn
                }
                Reply::Window(reply) => {
                    let shot = match problem {
                        Some(problem) => Err(WindowCopy::Failed(problem)),
                        None => shots.pop().ok_or_else(|| WindowCopy::Failed("nothing was copied".to_owned())),
                    };
                    drop(reply.send(shot));
                }
            }
        }
    }

    /// The connection ended (`problem` says how): every capture waiting is told, and the journal says why.
    fn broke(&mut self, problem: &str) {
        crate::screenshot::warn(&format!("the connection to the compositor ended: {problem}"));
        self.fail_all("the connection to the compositor broke");
    }

    fn fail_all(&mut self, problem: &str) {
        for capture in self.captures.drain(..) {
            match capture.reply {
                Reply::Screen(reply) => drop(reply.send(Err(problem.to_owned()))),
                Reply::Window(reply) => drop(reply.send(Err(WindowCopy::Failed(problem.to_owned())))),
            }
        }
    }
}

/// Whether the GPU buffer `copying` was copied into is what the compositor offered (fourcc, width, height).
fn fits_offer(copying: &Copying, (code, width, height): (u32, u32, u32)) -> bool {
    matches!(&copying.memory, Some(Target::Gpu(buffer, ..))
        if (buffer.fourcc, buffer.width, buffer.height) == (code, width, height))
}

/// The copy in shared memory, read and put upright.
fn read_shared(file: &File, copying: &Copying) -> Result<(Pixels, bool), String> {
    let Some((layout, width, height, stride)) = copying.offered else {
        return Err("the compositor copied without a buffer".to_owned());
    };
    let size = u64::from(stride) * u64::from(height);
    // read into memory not filled first (filling 16 MB with zeros only to overwrite it cost the key time)
    let mut raw = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    let read = file.take(size).read_to_end(&mut raw).map_err(|err| err.to_string());
    read.and_then(|got| if u64::try_from(got) == Ok(size) { Ok(()) } else { Err(format!("{got} of {size} bytes")) })
        .map_err(|err| format!("cannot read the copied screen: {err}"))
        .and_then(|()| {
            let buffer =
                Buffer { width, height, stride, layout, y_invert: copying.y_invert, transform: copying.transform };
            pixels::shown(raw, buffer)
        })
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(name, SHM_VERSION, handle, ())),
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, SEAT_VERSION, handle, ()));
                    state.data_device(handle);
                }
                "wl_output" if version >= OUTPUT_VERSION => {
                    let proxy = registry.bind(name, OUTPUT_VERSION, handle, ());
                    state.outputs.push(Output {
                        global: name,
                        proxy,
                        name: String::new(),
                        transform: Transform::default(),
                        size: None,
                        spare: None,
                    });
                }
                "zwlr_screencopy_manager_v1" => {
                    state.screencopy_version = version.min(SCREENCOPY_VERSION);
                    state.screencopy = Some(registry.bind(name, state.screencopy_version, handle, ()));
                }
                "hyprland_toplevel_export_manager_v1" => {
                    state.export = Some(registry.bind(name, EXPORT_VERSION, handle, ()));
                }
                "zwp_linux_dmabuf_v1" if version >= DMABUF_LISTING_VERSION => {
                    // the older version lists the layouts taken, the newer one names the GPU: both are asked
                    let _: ZwpLinuxDmabufV1 = registry.bind(name, DMABUF_LISTING_VERSION, handle, ());
                    let dmabuf: ZwpLinuxDmabufV1 = registry.bind(name, version.min(DMABUF_VERSION), handle, ());
                    if dmabuf.version() >= DMABUF_VERSION {
                        dmabuf.get_default_feedback(handle, ());
                    }
                    state.dmabuf = Some(dmabuf);
                }
                "zwlr_data_control_manager_v1" => {
                    state.data_control = Some(registry.bind(name, DATA_CONTROL_VERSION, handle, ()));
                    state.data_device(handle);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(index) = state.outputs.iter().position(|o| o.global == name) {
                    let output = state.outputs.remove(index);
                    if let Some(spare) = output.spare {
                        spare.destroy();
                    }
                    output.proxy.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_output::Event::Done) {
            return state.make_spares(handle); // a new output, or one whose size or turn changed
        }
        let Some(output) = state.outputs.iter_mut().find(|o| o.proxy == *proxy) else { return };
        match event {
            wl_output::Event::Name { name } => output.name = name,
            wl_output::Event::Mode { flags: WEnum::Value(flags), width, height, .. }
                if flags.contains(wl_output::Mode::Current) =>
            {
                output.size = u32::try_from(width).ok().zip(u32::try_from(height).ok());
            }
            wl_output::Event::Geometry { transform: WEnum::Value(transform), .. } => {
                output.transform = Transform::of_wayland(u32::from(transform)).unwrap_or_default();
            }
            _ => {}
        }
    }
}

fn layout_of(format: WEnum<wl_shm::Format>) -> Option<Layout> {
    match format {
        WEnum::Value(wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888) => Some(Layout::Bgrx),
        WEnum::Value(wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888) => Some(Layout::Rgbx),
        WEnum::Value(wl_shm::Format::Xrgb2101010 | wl_shm::Format::Argb2101010) => Some(Layout::Xrgb2101010),
        WEnum::Value(wl_shm::Format::Xbgr2101010 | wl_shm::Format::Abgr2101010) => Some(Layout::Xbgr2101010),
        _ => None,
    }
}

/// What a frame (an output's or a window's: the two protocols' frames say the same things) said.
#[derive(Clone, Copy)]
enum Said {
    Shared(WEnum<wl_shm::Format>, u32, u32, u32),
    Gpu(u32, u32, u32),
    BufferDone,
    Inverted(bool),
    /// With the time it carries (seconds' high and low halves, nanoseconds).
    Ready((u32, u32, u32)),
    Failed,
}

impl State {
    fn frame_said(&mut self, key: u64, said: Said, handle: &QueueHandle<Self>) {
        match said {
            Said::Shared(format, width, height, stride) => {
                if let (Some(copying), Some(layout)) = (self.copying.get_mut(&key), layout_of(format))
                    && copying.offered.is_none()
                {
                    copying.offered = Some((layout, width, height, stride));
                }
                let legacy = self.copying.get(&key).is_some_and(|c| matches!(c.frame, Source::Output(_)))
                    && self.screencopy_version < SCREENCOPY_VERSION;
                if legacy {
                    self.allocate(key, handle); // before version 3 the one buffer event is all there is
                }
            }
            Said::Gpu(code, width, height) => {
                if let Some(copying) = self.copying.get_mut(&key)
                    && copying.offered_gpu.is_none()
                {
                    copying.offered_gpu = Some((code, width, height));
                }
            }
            Said::BufferDone => {
                if let Some(copying) = self.copying.get(&key) {
                    trace_step(copying, "the compositor offered its buffers");
                }
                self.allocate(key, handle);
            }
            Said::Inverted(inverted) => {
                if let Some(copying) = self.copying.get_mut(&key) {
                    copying.y_invert = inverted;
                }
            }
            Said::Ready(time) => {
                if let Some(copying) = self.copying.get(&key) {
                    trace_began(copying, stamp(time));
                }
                self.ready(key);
            }
            Said::Failed => self.failed(key, handle),
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        key: &u64,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        let said = match event {
            Event::Buffer { format, width, height, stride } => Said::Shared(format, width, height, stride),
            Event::LinuxDmabuf { format, width, height } => Said::Gpu(format, width, height),
            Event::BufferDone => Said::BufferDone,
            Event::Flags { flags } => {
                Said::Inverted(matches!(flags, WEnum::Value(f) if f.contains(zwlr_screencopy_frame_v1::Flags::YInvert)))
            }
            Event::Ready { tv_sec_hi, tv_sec_lo, tv_nsec } => Said::Ready((tv_sec_hi, tv_sec_lo, tv_nsec)),
            Event::Failed => Said::Failed,
            _ => return,
        };
        state.frame_said(*key, said, handle);
    }
}

impl Dispatch<HyprlandToplevelExportFrameV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &HyprlandToplevelExportFrameV1,
        event: hyprland_toplevel_export_frame_v1::Event,
        key: &u64,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        use hyprland_toplevel_export_frame_v1::Event;
        let said = match event {
            Event::Buffer { format, width, height, stride } => Said::Shared(format, width, height, stride),
            Event::LinuxDmabuf { format, width, height } => Said::Gpu(format, width, height),
            Event::BufferDone => Said::BufferDone,
            Event::Flags { flags } => Said::Inverted(
                matches!(flags, WEnum::Value(f) if f.contains(hyprland_toplevel_export_frame_v1::Flags::YInvert)),
            ),
            Event::Ready { tv_sec_hi, tv_sec_lo, tv_nsec } => Said::Ready((tv_sec_hi, tv_sec_lo, tv_nsec)),
            Event::Failed => Said::Failed,
            _ => return,
        };
        state.frame_said(*key, said, handle);
    }
}

impl Dispatch<ZwpLinuxBufferParamsV1, Making> for State {
    fn event(
        state: &mut Self,
        params: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        making: &Making,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match (event, *making) {
            (zwp_linux_buffer_params_v1::Event::Created { buffer }, Making::Copy(key)) => {
                state.gpu_buffer_made(key, buffer);
            }
            (zwp_linux_buffer_params_v1::Event::Created { buffer }, Making::Spare(global)) => {
                state.spare_made(global, buffer);
            }
            (zwp_linux_buffer_params_v1::Event::Failed, Making::Copy(key)) => state.gpu_buffer_refused(key, handle),
            (zwp_linux_buffer_params_v1::Event::Failed, Making::Spare(_)) => {
                warn_gpu("the compositor did not take the GPU's buffer");
                state.no_gpu();
            }
            _ => return,
        }
        params.destroy();
    }

    event_created_child!(State, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (wl_buffer::WlBuffer, ()),
    ]);
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for State {
    fn event(
        state: &mut Self,
        feedback: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } => {
                state.main_device = <[u8; 8]>::try_from(device.as_slice()).ok().map(u64::from_ne_bytes);
            }
            zwp_linux_dmabuf_feedback_v1::Event::Done => feedback.destroy(), // only the main device was wanted
            _ => {} // the format table's descriptor is closed as it is dropped
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier { format, modifier_hi, modifier_lo } = event {
            state.taken.push((format, (u64::from(modifier_hi) << 32) | u64::from(modifier_lo)));
        }
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        device: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Other clients' clipboards are never read, but their offers are the protocol's: one is announced, then
        // named by the selection event that follows, so it lives until a newer selection replaces it.
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => state.offers.push(id),
            zwlr_data_control_device_v1::Event::Selection { id } => {
                let kept = id.map(|offer| offer.id());
                state.offers.retain(|offer| {
                    let current = Some(offer.id()) == kept;
                    if !current {
                        offer.destroy();
                    }
                    current
                });
            }
            zwlr_data_control_device_v1::Event::Finished => {
                // the seat went away: this device is done with
                for offer in state.offers.drain(..) {
                    offer.destroy();
                }
                if state.device.as_ref() == Some(device) {
                    device.destroy();
                    state.device = None;
                }
            }
            _ => {}
        }
    }

    event_created_child!(State, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        source: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                let Some(offered) = state.offered.as_ref().filter(|o| o.source == *source && o.mime == mime_type)
                else {
                    return; // closing the descriptor tells the reader there is nothing
                };
                let data = offered.data.clone();
                // a reader that takes its time must not hold up the next capture
                let sent = std::thread::Builder::new().name("neodesk-paste".to_owned()).spawn(move || {
                    let _ = File::from(fd).write_all(&data); // the reader went away: nothing to tell it
                });
                if let Err(err) = sent {
                    crate::screenshot::warn(&format!("a paste could not be served: {err}"));
                }
            }
            zwlr_data_control_source_v1::Event::Cancelled => {
                // another copy replaced ours: the picture's memory goes
                if state.offered.as_ref().is_some_and(|o| o.source == *source) {
                    state.offered = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

macro_rules! no_events {
    ($($proxy:ty),*) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(
                _: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

no_events!(
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_seat::WlSeat,
    ZwlrScreencopyManagerV1,
    HyprlandToplevelExportManagerV1,
    ZwlrDataControlManagerV1,
    ZwlrDataControlOfferV1
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_real_failure_ends_the_connection() {
        let would_block = WaylandError::Io(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        assert!(!ended(&would_block), "nothing whole to read yet, or a full socket: try again");
        let reset = WaylandError::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
        assert!(ended(&reset));
        let broken = WaylandError::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        assert!(ended(&broken));
    }

    #[test]
    fn the_time_a_copy_began_is_counted_from_its_asking() {
        let ms = Duration::from_millis;
        // asked 30 ms ago, it is 1000 ms on the clock: asked at 970
        assert_eq!(began_after(ms(30), ms(1000), ms(983)), Some(ms(13)));
        assert_eq!(began_after(ms(30), ms(1000), ms(970)), Some(ms(0)));
        assert_eq!(began_after(ms(30), ms(1000), ms(1000)), Some(ms(30)));
        assert_eq!(began_after(ms(30), ms(1000), ms(969)), None, "before it was asked: another clock");
        assert_eq!(began_after(ms(30), ms(1000), ms(1001)), None, "after it was ready: another clock");
    }

    #[test]
    fn the_time_of_a_ready_event_is_read_whole() {
        assert_eq!(stamp((0, 5, 250)), Duration::new(5, 250));
        assert_eq!(stamp((1, 2, 999_999_999)), Duration::new((1 << 32) + 2, 999_999_999));
        assert_eq!(stamp((u32::MAX, u32::MAX, u32::MAX)), Duration::MAX, "whatever is sent, nothing overflows");
    }

    #[test]
    fn a_window_is_named_by_the_low_half_of_its_address() {
        // the protocol's own example: d161e7b0 is 3512854448
        assert_eq!(window_handle("0xd161e7b0"), Some(3_512_854_448));
        assert_eq!(window_handle("0x55b38cb69ab0"), Some(0x8cb6_9ab0));
        assert_eq!(window_handle("d161e7b0"), Some(3_512_854_448));
        assert_eq!(window_handle("0xnot-hex"), None);
        assert_eq!(window_handle(""), None);
    }

    #[test]
    fn the_formats_outputs_are_copied_in_have_their_byte_layouts() {
        assert_eq!(layout_of_fourcc(0x3432_5258), Some(Layout::Bgrx), "XR24 is XRGB8888: blue first in memory");
        assert_eq!(layout_of_fourcc(0x3432_4258), Some(Layout::Rgbx), "XB24 is XBGR8888: red first");
        assert_eq!(layout_of_fourcc(0x3033_5258), Some(Layout::Xrgb2101010));
        assert_eq!(layout_of_fourcc(0x3231_564e), None, "NV12 is not read");
    }

    #[test]
    fn the_render_node_is_found_from_the_device_or_else_any() {
        // no device known: the first render node, if this machine has one
        let any = render_node(None);
        assert!(any.as_ref().is_none_or(|p| p.starts_with(DRI)), "{any:?}");
        // a device number that is no GPU's: still a render node (or none), never something else
        let nonsense = render_node(Some(u64::MAX));
        assert_eq!(nonsense, any);
    }
}
