// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! How long the compositor takes to copy the screen, by every way a client can ask for it.
//!
//! `copy_probe [ROUNDS]` copies the first output into buffers that are dropped at once (nothing is saved, shown or put
//! anywhere), ROUNDS times a way, [`GAP`] apart (longer than the 500 ms after which Hyprland counts the next copy as
//! the first of a share), and prints one line a way: the time from the request to `ready`, and the GPU's clock as the
//! copy was asked and when it was ready.
//!
//! `copy_probe boost ROUNDS` compares the copy into a tiled spare asked plainly and asked while the kernel is urged to
//! raise the GPU's clock for it ([`neodesk_shell::screenshot::boost`]), and prints one line a copy: the two ways in an
//! order drawn anew each round, the GPU's clock (asked, highest seen, ready), when its work was first seen queued and
//! the machine's load.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout, missing_docs)] // a measuring tool

use std::fs::File;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use neodesk_shell::screenshot::boost::{Booster, Queued, Work};
use neodesk_shell::screenshot::gpu::{Device, Dmabuf};
use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// Between copies: the GPU idles and Hyprland's share has ended.
const GAP: Duration = Duration::from_millis(1300);
/// Within the 500 ms in which Hyprland counts copies as one share.
const SHORT_GAP: Duration = Duration::from_millis(200);
/// The gaps differ by this each round, so the copies fall anywhere in a refresh.
const DRIFT: Duration = Duration::from_micros(2300);
const NODE: &str = "/dev/dri/renderD128";
const CLOCK: &str = "/sys/class/drm/card1/gt_act_freq_mhz";
/// Between two looks at whether the copy is queued or done.
const LOOK: Duration = Duration::from_micros(250);
const XRGB: u32 = 0x3432_5258;
const LINEAR: u64 = 0;
/// `I915_FORMAT_MOD_X_TILED` and `I915_FORMAT_MOD_Y_TILED`.
const X_TILED: u64 = (1 << 56) | 1;
const Y_TILED: u64 = (1 << 56) | 2;

#[derive(Default)]
struct State {
    shm: Option<wl_shm::WlShm>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    captures: Option<ExtImageCopyCaptureManagerV1>,
    output: Option<wl_output::WlOutput>,
    /// Fourcc, width and height.
    offered: Option<(u32, u32, u32)>,
    stride: u32,
    offered_done: bool,
    ready: bool,
    failed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Buffer {
    Shared,
    Gpu(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Copy,
    WithDamage,
    ImageCopyCapture,
}

struct Way {
    name: &'static str,
    buffer: Buffer,
    /// The buffer is made before the clock starts.
    spare: bool,
    ask: Ask,
    gap: Duration,
}

struct Made {
    wl: wl_buffer::WlBuffer,
    gpu: Option<Dmabuf>,
    _file: Option<File>,
}

struct Took {
    ms: f64,
    clock_asked: String,
    clock_ready: String,
}

fn clock() -> String {
    std::fs::read_to_string(CLOCK).map_or_else(|_| "?".to_owned(), |s| s.trim().to_owned())
}

fn make(state: &State, device: &Device, qh: &QueueHandle<State>, way: &Way) -> Option<Made> {
    let (code, width, height) = state.offered?;
    let (w, h) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
    match way.buffer {
        Buffer::Shared => {
            let stride = state.stride.max(width * 4);
            let file = File::from(memfd_create("copy-probe", MFdFlags::MFD_CLOEXEC).ok()?);
            file.set_len(u64::from(stride) * u64::from(height)).ok()?;
            let bytes = i32::try_from(stride * height).ok()?;
            let pool = state.shm.as_ref()?.create_pool(file.as_fd(), bytes, qh, ());
            let wl = pool.create_buffer(0, w, h, i32::try_from(stride).ok()?, wl_shm::Format::Xrgb8888, qh, ());
            pool.destroy();
            Some(Made { wl, gpu: None, _file: Some(file) })
        }
        Buffer::Gpu(modifier) => {
            let made = device.allocate(code, &[modifier], width, height);
            let made = made.map_err(|err| println!("  {}: {err}", way.name)).ok()?;
            let params = state.dmabuf.as_ref()?.create_params(qh, ());
            #[allow(clippy::cast_possible_truncation)] // the modifier's halves
            let (high, low) = ((made.modifier >> 32) as u32, made.modifier as u32);
            params.add(made.fd.as_fd(), 0, made.offset, made.stride, high, low);
            let wl = params.create_immed(w, h, code, zwp_linux_buffer_params_v1::Flags::empty(), qh, ());
            params.destroy();
            Some(Made { wl, gpu: Some(made), _file: None })
        }
    }
}

fn wait(queue: &mut EventQueue<State>, state: &mut State, done: fn(&State) -> bool) -> Option<()> {
    while !done(state) && !state.failed {
        queue.blocking_dispatch(state).ok()?;
    }
    (!state.failed).then_some(())
}

fn one(
    queue: &mut EventQueue<State>,
    state: &mut State,
    device: &Device,
    way: &Way,
    spare: &mut Option<Made>,
) -> Option<Took> {
    let qh = queue.handle();
    (state.offered_done, state.ready, state.failed) = (false, false, false);
    let clock_asked = clock();
    let begun = Instant::now();
    let output = state.output.clone()?;
    let session = if way.ask == Ask::ImageCopyCapture {
        let source = state.sources.as_ref()?.create_source(&output, &qh, ());
        let options = ext_image_copy_capture_manager_v1::Options::empty();
        Some(state.captures.as_ref()?.create_session(&source, options, &qh, ()))
    } else {
        None
    };
    let frame = match &session {
        Some(_) => None,
        None => Some(state.screencopy.as_ref()?.capture_output(0, &output, &qh, ())),
    };
    wait(queue, state, |s| s.offered_done)?;
    let made = spare.take().or_else(|| make(state, device, &qh, way))?;
    let (_, width, height) = state.offered?;
    let mut captured = None;
    match (&session, &frame) {
        (Some(session), _) => {
            let capture = session.create_frame(&qh, ());
            capture.attach_buffer(&made.wl);
            capture.damage_buffer(0, 0, i32::try_from(width).ok()?, i32::try_from(height).ok()?);
            capture.capture();
            captured = Some(capture);
        }
        (None, Some(frame)) if way.ask == Ask::WithDamage => frame.copy_with_damage(&made.wl),
        (None, Some(frame)) => frame.copy(&made.wl),
        (None, None) => return None,
    }
    wait(queue, state, |s| s.ready)?;
    let ms = begun.elapsed().as_secs_f64() * 1000.0;
    let clock_ready = clock();
    if let Some(capture) = captured {
        capture.destroy();
    }
    if let Some(frame) = frame {
        frame.destroy();
    }
    if let Some(session) = session {
        session.destroy();
    }
    if way.spare {
        *spare = Some(made);
    } else {
        made.wl.destroy();
    }
    Some(Took { ms, clock_asked, clock_ready })
}

fn ways() -> Vec<Way> {
    let way = |name, buffer, spare, ask, gap| Way { name, buffer, spare, ask, gap };
    let linear = Buffer::Gpu(LINEAR);
    vec![
        way("copy, shared memory", Buffer::Shared, false, Ask::Copy, GAP),
        way("copy, GPU linear, made at the key", linear, false, Ask::Copy, GAP),
        way("copy, GPU linear, spare", linear, true, Ask::Copy, GAP),
        way("copy, GPU X-tiled, spare", Buffer::Gpu(X_TILED), true, Ask::Copy, GAP),
        way("copy, GPU Y-tiled, spare", Buffer::Gpu(Y_TILED), true, Ask::Copy, GAP),
        way("copy_with_damage, GPU linear, spare", linear, true, Ask::WithDamage, GAP),
        way("ext-image-copy-capture, GPU linear, spare", linear, true, Ask::ImageCopyCapture, GAP),
        way("copy, spare, the last copy 200 ms ago", linear, true, Ask::Copy, SHORT_GAP),
        way("copy_with_damage, spare, the last 200 ms ago", linear, true, Ask::WithDamage, SHORT_GAP),
    ]
}

/// What a copy's watcher saw.
#[derive(Default)]
struct Seen {
    first_queued_ms: Option<f64>,
    highest: u32,
    looks: u32,
}

/// Until `done`: look at the clock every [`LOOK`], and with `work` urge it on.
fn watch(begun: Instant, work: Option<&Work>, done: &std::sync::atomic::AtomicBool) -> Seen {
    let mut seen = Seen::default();
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        if work.is_some_and(|w| w.urge() == Queued::Unfinished) && seen.first_queued_ms.is_none() {
            seen.first_queued_ms = Some(begun.elapsed().as_secs_f64() * 1000.0);
        }
        seen.highest = seen.highest.max(clock().parse().unwrap_or(0));
        seen.looks += 1;
        std::thread::sleep(LOOK);
    }
    seen
}

/// The two ways compared, both with a watcher reading the clock (so the watching itself is in both).
fn compare(queue: &mut EventQueue<State>, state: &mut State, device: &Device, rounds: u32) {
    let booster = Booster::open(std::path::Path::new(NODE));
    println!("booster: {}", booster.is_some());
    let gpu = Buffer::Gpu(Y_TILED);
    let way = Way { name: "tiled spare", buffer: gpu, spare: true, ask: Ask::Copy, gap: GAP };
    let mut spare = None;
    one(queue, state, device, &way, &mut spare); // makes the spare
    let mut random = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos()) | 1;
    for round in 0..rounds {
        random = random.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
        let urged_first = (random >> 40) & 1 == 1;
        for urged in [urged_first, !urged_first] {
            std::thread::sleep(way.gap + DRIFT * round);
            let fd = spare.as_ref().and_then(|s: &Made| s.gpu.as_ref()).map(|g| g.fd.as_fd());
            let work = fd.filter(|_| urged).and_then(|fd| booster.as_ref()?.work(fd));
            let done = std::sync::atomic::AtomicBool::new(false);
            let begun = Instant::now();
            let (took, seen) = std::thread::scope(|scope| {
                let watcher = scope.spawn(|| watch(begun, work.as_ref(), &done));
                let took = one(queue, state, device, &way, &mut spare);
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                (took, watcher.join().unwrap())
            });
            let Some(took) = took else { continue };
            let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
            println!(
                "{} {:.1} ms MHz {} {} {} queued {} looks {} load {}",
                if urged { "urged" } else { "plain" },
                took.ms,
                took.clock_asked,
                seen.highest,
                took.clock_ready,
                seen.first_queued_ms.map_or_else(|| "-".to_owned(), |ms| format!("{ms:.1}")),
                seen.looks,
                load.split(' ').next().unwrap_or("?"),
            );
        }
    }
}

fn main() {
    let boost = std::env::args().nth(1).is_some_and(|a| a == "boost");
    let rounds: u32 = std::env::args().nth(if boost { 2 } else { 1 }).and_then(|n| n.parse().ok()).unwrap_or(12);
    let connection = Connection::connect_to_env().expect("a compositor");
    let mut queue = connection.new_event_queue::<State>();
    let mut state = State::default();
    connection.display().get_registry(&queue.handle(), ());
    queue.roundtrip(&mut state).unwrap();
    queue.roundtrip(&mut state).unwrap();
    let device = Device::open(std::path::Path::new(NODE)).expect("the GPU");
    if boost {
        return compare(&mut queue, &mut state, &device, rounds);
    }
    for way in &ways() {
        let mut spare = None;
        let mut found: Vec<Took> = Vec::new();
        for round in 0..=rounds {
            // the first makes the spare (and is no copy soon after another)
            if let Some(took) = one(&mut queue, &mut state, &device, way, &mut spare).filter(|_| round > 0) {
                found.push(took);
            }
            std::thread::sleep(way.gap + DRIFT * round);
        }
        let (Some(first), Some(last)) = (found.first(), found.last()) else {
            println!("{:46} not offered here", way.name);
            continue;
        };
        let clocks = format!(
            "{}->{} (first), {}->{} (last)",
            first.clock_asked, first.clock_ready, last.clock_asked, last.clock_ready
        );
        let mut ms: Vec<f64> = found.iter().map(|t| t.ms).collect();
        ms.sort_by(f64::total_cmp);
        let n = ms.len();
        println!(
            "{:46} median {:5.1}  min {:5.1}  max {:5.1} ms  n {n}  MHz {clocks}",
            way.name,
            ms[n / 2],
            ms[0],
            ms[n - 1]
        );
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, .. } = event else { return };
        match interface.as_str() {
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "wl_output" if state.output.is_none() => state.output = Some(registry.bind(name, 1, qh, ())),
            "zwlr_screencopy_manager_v1" => state.screencopy = Some(registry.bind(name, 3, qh, ())),
            "zwp_linux_dmabuf_v1" => state.dmabuf = Some(registry.bind(name, 3, qh, ())),
            "ext_output_image_capture_source_manager_v1" => state.sources = Some(registry.bind(name, 1, qh, ())),
            "ext_image_copy_capture_manager_v1" => state.captures = Some(registry.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer { stride, .. } => state.stride = stride,
            Event::LinuxDmabuf { format, width, height } => state.offered = Some((format, width, height)),
            Event::BufferDone => state.offered_done = true,
            Event::Ready { .. } => state.ready = true,
            Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                let code = state.offered.map_or(XRGB, |o| o.0);
                state.offered = Some((code, width, height));
            }
            Event::Done => state.offered_done = true,
            Event::Stopped => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => state.ready = true,
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                if let WEnum::Value(reason) = reason {
                    println!("  ext-image-copy-capture failed: {reason:?}");
                }
                state.failed = true;
            }
            _ => {}
        }
    }
}

macro_rules! silent {
    ($($proxy:ty),*) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(
                _: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}
silent!(wl_shm::WlShm, wl_output::WlOutput, wl_buffer::WlBuffer, ZwpLinuxDmabufV1, ZwpLinuxBufferParamsV1);
delegate_noop!(State: wl_shm_pool::WlShmPool);
delegate_noop!(State: ZwlrScreencopyManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
