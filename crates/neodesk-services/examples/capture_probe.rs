// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Diagnostic live probe: capture a window by stable id, logging every protocol stage.
//! Usage: `capture_probe <stable_id>` (needs `WAYLAND_DISPLAY` of the running session).
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::HashMap;
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_registry, wl_shm::WlShm, wl_shm_pool::WlShmPool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options as CaptureOptions},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

/// How long to wait for the capture session to report its buffer size.
const SESSION_WAIT: Duration = Duration::from_secs(3);
/// How long to wait for a captured frame to arrive.
const FRAME_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent protocol event flags, not a state machine: a session can report done and later stopped"
)]
struct St {
    shm: Option<WlShm>,
    list: Option<ExtForeignToplevelListV1>,
    source_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    capture_mgr: Option<ExtImageCopyCaptureManagerV1>,
    handles: Vec<ExtForeignToplevelHandleV1>,
    identifiers: HashMap<u32, String>,
    width: u32,
    height: u32,
    formats: Vec<String>,
    session_done: bool,
    session_stopped: bool,
    frame_ready: bool,
    frame_failed: bool,
    flip: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for St {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(name, version.min(1), qh, ())),
                "ext_foreign_toplevel_list_v1" => state.list = Some(registry.bind(name, version.min(1), qh, ())),
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    state.source_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.capture_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}
impl Dispatch<WlShm, ()> for St {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wayland_client::protocol::wl_shm::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlShmPool, ()> for St {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: <WlShmPool as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<WlBuffer, ()> for St {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: <WlBuffer as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ExtImageCaptureSourceV1, ()> for St {
    fn event(
        _: &mut Self,
        _: &ExtImageCaptureSourceV1,
        _: <ExtImageCaptureSourceV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for St {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        _: <ExtForeignToplevelImageCaptureSourceManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for St {
    fn event(
        _: &mut Self,
        _: &ExtImageCopyCaptureManagerV1,
        _: <ExtImageCopyCaptureManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for St {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.handles.push(toplevel);
        }
    }
    wayland_client::event_created_child!(St, ExtForeignToplevelListV1, [ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ())]);
}
impl Dispatch<ExtForeignToplevelHandleV1, ()> for St {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } = event {
            state.identifiers.insert(handle.id().protocol_id(), identifier);
        }
    }
}
impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for St {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.width = width;
                state.height = height;
                eprintln!("session buffer_size {width}x{height}");
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                state.formats.push(format!("{format:?}"));
                eprintln!("session shm_format {format:?}");
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                state.session_done = true;
                eprintln!("session done");
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                state.session_stopped = true;
                eprintln!("session STOPPED");
            }
            _ => {}
        }
    }
}
impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for St {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform: WEnum::Value(tf) } => {
                state.flip = tf == wayland_client::protocol::wl_output::Transform::Flipped180;
                eprintln!("frame transform {tf:?}");
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                state.frame_ready = true;
                eprintln!("frame READY");
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                state.frame_failed = true;
                eprintln!("frame FAILED {reason:?}");
            }
            _ => {}
        }
    }
}

fn wait(
    conn: &Connection,
    queue: &mut EventQueue<St>,
    state: &mut St,
    timeout: Duration,
    done: impl Fn(&St) -> bool,
) -> bool {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    let deadline = Instant::now() + timeout;
    loop {
        if done(state) {
            return true;
        }
        if queue.dispatch_pending(state).is_err() {
            return false;
        }
        if done(state) {
            return true;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if conn.flush().is_err() {
            return false;
        }
        let Some(guard) = conn.prepare_read() else {
            continue;
        };
        let timeout_ms = u16::try_from(remaining.as_millis().min(u128::from(u16::MAX))).unwrap_or(u16::MAX);
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(fd, PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(timeout_ms)) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {
                if guard.read().is_err() {
                    return false;
                }
            }
        }
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("capture_probe: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Some(id) = std::env::args().nth(1) else {
        return Err("usage: capture_probe <stable_id>".into());
    };
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue::<St>();
    let qh = queue.handle();
    let mut state = St::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    eprintln!(
        "globals: shm={} list={} source_mgr={} capture_mgr={}",
        state.shm.is_some(),
        state.list.is_some(),
        state.source_mgr.is_some(),
        state.capture_mgr.is_some()
    );
    eprintln!("handles={} identifiers={:?}", state.handles.len(), state.identifiers.values().collect::<Vec<_>>());
    let handle =
        state.handles.iter().find(|h| state.identifiers.get(&h.id().protocol_id()).is_some_and(|v| v == &id)).cloned();
    let Some(handle) = handle else {
        eprintln!("NO HANDLE for {id}");
        std::process::exit(1);
    };
    let source = state
        .source_mgr
        .as_ref()
        .ok_or("compositor has no foreign-toplevel capture source manager global")?
        .create_source(&handle, &qh, ());
    let session = state
        .capture_mgr
        .as_ref()
        .ok_or("compositor has no image-copy capture manager global")?
        .create_session(&source, CaptureOptions::empty(), &qh, ());
    let ok = wait(&conn, &mut queue, &mut state, SESSION_WAIT, |s| s.session_done || s.session_stopped);
    eprintln!(
        "session wait ok={ok} done={} stopped={} size={}x{} formats={:?}",
        state.session_done, state.session_stopped, state.width, state.height, state.formats
    );
    if !state.session_done || state.width == 0 {
        std::process::exit(1);
    }
    let (w, h) = (state.width, state.height);
    let stride = w * 4;
    let len = (stride * h) as usize;
    let file = File::from(memfd_create("probe", MFdFlags::MFD_CLOEXEC)?);
    file.set_len(len as u64)?;
    let pool = state.shm.as_ref().ok_or("compositor has no wl_shm global")?.create_pool(
        file.as_fd(),
        i32::try_from(len)?,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(
        0,
        w.cast_signed(),
        h.cast_signed(),
        stride.cast_signed(),
        wayland_client::protocol::wl_shm::Format::Xrgb8888,
        &qh,
        (),
    );
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, w.cast_signed(), h.cast_signed());
    frame.capture();
    let ok = wait(&conn, &mut queue, &mut state, FRAME_WAIT, |s| s.frame_ready || s.frame_failed || s.session_stopped);
    eprintln!(
        "frame wait ok={ok} ready={} failed={} stopped={} flip={}",
        state.frame_ready, state.frame_failed, state.session_stopped, state.flip
    );
    if state.frame_ready {
        let mut raw = vec![0u8; len];
        file.read_exact_at(&mut raw, 0)?;
        let _ = file.as_raw_fd();
        let ppm = neodesk_services::capture::shm_to_ppm(
            &raw,
            w,
            h,
            stride,
            neodesk_services::capture::ShmPixelFormat::Xrgb8888,
            state.flip,
        )
        .ok_or("ppm conversion failed")?;
        std::fs::write("/tmp/capture_probe.ppm", &ppm)?;
        let distinct: std::collections::HashSet<u8> = raw.iter().copied().collect();
        println!("OK {}x{} ppm={} bytes distinct={}", w, h, ppm.len(), distinct.len());
    } else {
        std::process::exit(1);
    }
    Ok(())
}
