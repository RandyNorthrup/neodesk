//! The screen's pixels and the clipboard, straight from the compositor, on a thread and connection of their own.
//!
//! Captures use wlr-screencopy (Hyprland and Sway both have it): each output is copied, without the pointer, into
//! shared memory the moment the key asks for it, all outputs at once. The clipboard uses wlr-data-control, which a
//! client may set without having the keyboard focus (a screenshot of the whole screen shows no surface first), as
//! `wl-copy` does: the picture stays offered from this process's memory until another copy replaces it.
//!
//! The thread waits in `poll` on the connection and a wake-up socket, so it costs nothing while nothing is asked of
//! it. GTK's own connection is not used: its events are GTK's, and a capture must not wait for GTK's main loop.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use futures_channel::oneshot;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_seat, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child};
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

use super::pixels::{self, Buffer, Layout, Pixels, Transform};

/// The highest versions this client speaks.
const OUTPUT_VERSION: u32 = 4; // `name`: outputs are matched to GTK's monitors by it
const SCREENCOPY_VERSION: u32 = 3; // `buffer_done`
const DATA_CONTROL_VERSION: u32 = 1;
const SHM_VERSION: u32 = 1;
const SEAT_VERSION: u32 = 1;
/// The in-memory file an output is copied into (its name shows only in /proc).
const COPY_FILE: &str = "neodesk-screen";
const THREAD_NAME: &str = "neodesk-screen";

/// One output's picture, as it was shown.
pub struct Shot {
    /// The output's name (eDP-1).
    pub output: String,
    /// Its pixels.
    pub pixels: Pixels,
    /// They are red first (RGBX) as the compositor wrote them, not BGRX.
    pub red_first: bool,
}

type Reply = oneshot::Sender<Result<Vec<Shot>, String>>;

enum Command {
    Capture(Reply),
    Offer { id: u64, mime: String, data: glib::Bytes },
    Withdraw(u64),
}

/// The connection's thread, asked through a channel.
pub struct Client {
    commands: mpsc::Sender<Command>,
    wake: UnixStream,
    /// Cleared when the thread ends (the compositor closed the connection): a new client is then made.
    alive: Arc<AtomicBool>,
}

/// Clears the thread's `alive` flag when the thread ends, however it ends.
struct Ending(Arc<AtomicBool>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Client {
    /// Start the thread and connect (`WAYLAND_DISPLAY`); nothing is captured until asked.
    ///
    /// # Errors
    /// The thread or its wake-up socket could not be made.
    pub fn start() -> Result<Self, String> {
        let (wake, woken) = UnixStream::pair().map_err(|err| format!("no wake-up socket: {err}"))?;
        woken.set_nonblocking(true).map_err(|err| err.to_string())?;
        let (commands, received) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let ending = Ending(Arc::clone(&alive));
        std::thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || {
                let _ending = ending;
                run(&received, &woken);
            })
            .map_err(|err| format!("no capture thread: {err}"))?;
        Ok(Self { commands, wake, alive })
    }

    /// Whether its thread and connection are still there.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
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
}

/// One output being copied.
struct Copying {
    output: String,
    transform: Transform,
    frame: ZwlrScreencopyFrameV1,
    offered: Option<(Layout, u32, u32, u32)>,
    memory: Option<(File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer)>,
    y_invert: bool,
    result: Option<Result<(Pixels, bool), String>>,
    /// When it was asked for (`NEODESK_TRACE` logs how long each step took).
    asked: std::time::Instant,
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
}

fn run(commands: &mpsc::Receiver<Command>, woken: &UnixStream) {
    let session = Connection::connect_to_env().map_err(|err| format!("cannot reach the compositor: {err}")).and_then(
        |connection| {
            let mut queue = connection.new_event_queue();
            let mut state = State::default();
            connection.display().get_registry(&queue.handle(), ());
            // the globals, then what the outputs say about themselves (their names)
            for _ in 0..2 {
                queue.roundtrip(&mut state).map_err(|err| format!("the compositor did not answer: {err}"))?;
            }
            state.data_device(&queue.handle());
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
        if let Command::Capture(reply) = command {
            drop(reply.send(Err(problem.to_owned())));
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

/// Whether `problem` ends the connection. "Would block" does not: a read woken with nothing whole to read yet (it
/// came on Hyprland, between two captures, and ended the connection when taken for an error), or a full socket.
fn ended(problem: &WaylandError) -> bool {
    !matches!(problem, WaylandError::Io(err) if err.kind() == std::io::ErrorKind::WouldBlock)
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
        match connection.flush() {
            Err(problem) if ended(&problem) => return state.broke(&problem.to_string()),
            _ => {} // sent, or the socket is full for now: the rest goes on the next turn
        }
        if let Some(guard) = queue.prepare_read() {
            let mut fds =
                [PollFd::new(guard.connection_fd(), PollFlags::POLLIN), PollFd::new(woken.as_fd(), PollFlags::POLLIN)];
            if poll(&mut fds, PollTimeout::NONE).is_err() {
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

impl State {
    fn data_device(&mut self, handle: &QueueHandle<Self>) {
        if self.device.is_none()
            && let (Some(manager), Some(seat)) = (&self.data_control, &self.seat)
        {
            self.device = Some(manager.get_data_device(seat, handle, ()));
        }
    }

    fn obey(&mut self, command: Command, handle: &QueueHandle<Self>) {
        match command {
            Command::Capture(reply) => self.start_capture(reply, handle),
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

    fn start_capture(&mut self, reply: Reply, handle: &QueueHandle<Self>) {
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
            self.copying.insert(
                key,
                Copying {
                    asked: std::time::Instant::now(),
                    output: output.name.clone(),
                    transform: output.transform,
                    frame,
                    offered: None,
                    memory: None,
                    y_invert: false,
                    result: None,
                },
            );
            frames.push(key);
        }
        self.captures.push(Capture { reply, frames });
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

    /// Copy into shared memory once the compositor has said what it offers.
    fn allocate(&mut self, key: u64, handle: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else { return self.finish(key, Err("no shared memory (wl_shm)".to_owned())) };
        let Some(copying) = self.copying.get_mut(&key) else { return };
        if copying.memory.is_some() {
            return;
        }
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
            Ok((file, pool, buffer))
        })();
        match made {
            Ok(memory) => {
                copying.frame.copy(&memory.2);
                trace_step(copying, &format!("buffer offered ({layout:?} {width}x{height}), copy asked"));
                copying.memory = Some(memory);
            }
            Err(problem) => self.finish(key, Err(format!("cannot copy the screen: {problem}"))),
        }
    }

    fn ready(&mut self, key: u64) {
        let Some(copying) = self.copying.get_mut(&key) else { return };
        let (Some((layout, width, height, stride)), Some((file, _, _))) = (copying.offered, &copying.memory) else {
            return self.finish(key, Err("the compositor copied without a buffer".to_owned()));
        };
        trace_step(copying, "copied by the compositor");
        let size = u64::from(stride) * u64::from(height);
        // read into memory not filled first (filling 16 MB with zeros only to overwrite it cost the key time)
        let mut raw = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        let read = file.take(size).read_to_end(&mut raw).map_err(|err| err.to_string());
        let result = read
            .and_then(|got| if u64::try_from(got) == Ok(size) { Ok(()) } else { Err(format!("{got} of {size} bytes")) })
            .map_err(|err| format!("cannot read the copied screen: {err}"))
            .and_then(|()| {
                let buffer =
                    Buffer { width, height, stride, layout, y_invert: copying.y_invert, transform: copying.transform };
                pixels::shown(raw, buffer)
            });
        trace_step(copying, "read and put upright");
        self.finish(key, result);
    }

    fn finish(&mut self, key: u64, result: Result<(Pixels, bool), String>) {
        if let Some(copying) = self.copying.get_mut(&key) {
            if copying.result.is_none() {
                copying.result = Some(result);
            }
            copying.frame.destroy();
            if let Some((_, pool, buffer)) = copying.memory.take() {
                buffer.destroy();
                pool.destroy();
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
                    Some((output, Ok((pixels, red_first)))) => shots.push(Shot { output, pixels, red_first }),
                    Some((output, Err(err))) => problem = Some(format!("{output}: {err}")),
                    None => {}
                }
            }
            drop(capture.reply.send(problem.map_or(Ok(shots), Err)));
        }
    }

    /// The connection ended (`problem` says how): every capture waiting is told, and the journal says why.
    fn broke(&mut self, problem: &str) {
        crate::screenshot::warn(&format!("the connection to the compositor ended: {problem}"));
        self.fail_all("the connection to the compositor broke");
    }

    fn fail_all(&mut self, problem: &str) {
        for capture in self.captures.drain(..) {
            drop(capture.reply.send(Err(problem.to_owned())));
        }
    }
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
                    });
                }
                "zwlr_screencopy_manager_v1" => {
                    state.screencopy_version = version.min(SCREENCOPY_VERSION);
                    state.screencopy = Some(registry.bind(name, state.screencopy_version, handle, ()));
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
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.iter_mut().find(|o| o.proxy == *proxy) else { return };
        match event {
            wl_output::Event::Name { name } => output.name = name,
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

impl Dispatch<ZwlrScreencopyFrameV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        key: &u64,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let key = *key;
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer { format, width, height, stride } => {
                if let (Some(copying), Some(layout)) = (state.copying.get_mut(&key), layout_of(format))
                    && copying.offered.is_none()
                {
                    copying.offered = Some((layout, width, height, stride));
                }
                if state.screencopy_version < SCREENCOPY_VERSION {
                    state.allocate(key, handle); // before version 3 the one buffer event is all there is
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => state.allocate(key, handle),
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                if let Some(copying) = state.copying.get_mut(&key) {
                    copying.y_invert =
                        matches!(flags, WEnum::Value(f) if f.contains(zwlr_screencopy_frame_v1::Flags::YInvert));
                }
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.ready(key),
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.finish(key, Err("the compositor could not copy the screen".to_owned()));
            }
            _ => {}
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
}
