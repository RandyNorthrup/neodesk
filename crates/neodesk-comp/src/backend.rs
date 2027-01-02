// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Display backend runners for `neodesk-comp`:
//! - [`run_headless`]: real Wayland + IPC compositor on a virtual output (zero GPU required, drives CI tests).
//! - [`run_nested`]: live nested desktop window (`winit` + `GlesRenderer`) with full keyboard, shortcut, pointer,
//!   layer-shell, atomic session-lock, and window rendering.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use neodesk_core::compositor::neodesk::{EVENTS_SOCKET_NAME, SOCKET_NAME};
use neodesk_core::paths;
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event as InputEventTrait, GestureBeginEvent, GestureEndEvent,
    GesturePinchUpdateEvent as BackendPinchUpdate, GestureSwipeUpdateEvent as BackendSwipeUpdate, InputBackend,
    InputEvent, InputTime, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, ProximityState,
    TabletToolButtonEvent, TabletToolEvent, TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState,
};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent};
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupKind, PopupManager, WindowSurfaceType, layer_map_for_output};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageSurfaceData, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, MotionEvent, RelativeMotionEvent,
};
use smithay::input::tablet::tool::{
    AxisFrame as TabletAxisFrame, ButtonEvent as TabletButtonEvent, DownEvent as TabletDownEvent,
    MotionEvent as TabletMotionEvent, ProximityInEvent, ProximityOutEvent, TabletToolHandle, UpEvent as TabletUpEvent,
};
use smithay::input::tablet::{TabletDescriptor, TabletSeatTrait};
use smithay::output::{Mode as OutputMode, Output, Scale};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, Resource};
use smithay::utils::{Clock, Logical, Monotonic, Point, Rectangle, SERIAL_COUNTER, Transform};
use smithay::wayland::compositor::with_states;
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer};
use smithay::wayland::socket::ListeningSocketSource;

use crate::cursor::CursorThemeCache;
use crate::drm;
use crate::handlers::focus_at;
use crate::ipc;
use crate::smooth_scroll::Turn;
use crate::state::{ClientState, NeoDeskComp};
use crate::{BackendKind, CompConfig};

/// Background backdrop color (deep rose-obsidian matching NeoDesk glass).
/// Solid black used when the session is locked without an active lock surface.
pub(crate) const LOCKED_BLACK_RGBA: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Resolve runtime socket paths cleanly from [`CompConfig`], the active [`BackendKind`], and `$XDG_RUNTIME_DIR`.
///
/// Headless instances always isolate omitted IPC sockets per PID so tests or background probes can never collide
/// with a running desktop session's `neodesk-comp.sock`. Nested instances similarly fall back to PID-scoped sockets
/// whenever the default session socket already has a live compositor listening on it.
pub(crate) fn socket_paths(config: &CompConfig, backend: BackendKind) -> Result<(PathBuf, PathBuf), String> {
    if let (Some(c), Some(e)) = (&config.ipc_socket, &config.events_socket) {
        return Ok((c.clone(), e.clone()));
    }
    let dirs = paths::resolve().map_err(|err| format!("XDG path resolution failed: {err}"))?;
    let base = dirs.runtime_dir.unwrap_or_else(|| dirs.state_home.clone());
    let default_control = base.join(SOCKET_NAME);
    let default_events = base.join(EVENTS_SOCKET_NAME);
    let pid = std::process::id();

    let (fallback_control, fallback_events) = match backend {
        BackendKind::Headless => (
            base.join(format!("neodesk-comp-headless-{pid}.sock")),
            base.join(format!("neodesk-comp-headless-{pid}-events.sock")),
        ),
        BackendKind::Nested if ipc::socket_is_active(&default_control) || ipc::socket_is_active(&default_events) => (
            base.join(format!("neodesk-comp-nested-{pid}.sock")),
            base.join(format!("neodesk-comp-nested-{pid}-events.sock")),
        ),
        BackendKind::Drm | BackendKind::Nested | BackendKind::Auto => (default_control, default_events),
    };

    let control = config.ipc_socket.clone().unwrap_or(fallback_control);
    let events = config.events_socket.clone().unwrap_or(fallback_events);
    Ok((control, events))
}

/// Spawn a supervised greeter child (`--greeter`) with `WAYLAND_DISPLAY` and compositor IPC sockets so the
/// compositor can exit cleanly as soon as the greeter finishes authentication and closes.
pub(crate) fn spawn_greeter_child(state: &NeoDeskComp, command: &[String]) -> Option<std::process::Child> {
    let (program, rest) = command.split_first()?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(rest)
        .env("WAYLAND_DISPLAY", &state.wayland_socket_name)
        .env(neodesk_core::compositor::neodesk::SOCKET_VAR, state.ipc_socket_path.as_os_str())
        .env(neodesk_core::compositor::neodesk::EVENTS_SOCKET_VAR, state.events_socket_path.as_os_str());
    if crate::is_quiet_stdio() {
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    }
    match cmd.spawn() {
        Ok(child) => Some(child),
        Err(err) => {
            crate::log_line(&format!("failed to start greeter command '{program}': {err}"));
            None
        }
    }
}

/// Check whether a supervised greeter child has exited (`true` means the greeter is done and the compositor exits).
pub(crate) fn greeter_child_exited(child: &mut Option<std::process::Child>) -> bool {
    let Some(proc) = child.as_mut() else {
        return false;
    };
    matches!(proc.try_wait(), Ok(Some(_)))
}

/// Ensure a supervised greeter child is stopped when the compositor shuts down.
pub(crate) fn stop_greeter_child(child: &mut Option<std::process::Child>) {
    if let Some(mut proc) = child.take() {
        if matches!(proc.try_wait(), Ok(None)) {
            let _ = proc.kill();
        }
        let _ = proc.wait();
    }
}

/// Remove the compositor's private IPC sockets on clean shutdown.
pub(crate) fn cleanup_sockets(control: &PathBuf, events: &PathBuf) {
    let _ = fs::remove_file(control);
    let _ = fs::remove_file(events);
}

/// Bind the Wayland listening socket and attach both it and `Display` to `event_loop`.
pub(crate) fn bind_wayland(
    config: &CompConfig,
    display: Display<NeoDeskComp>,
    event_loop: &EventLoop<'static, NeoDeskComp>,
) -> Result<(String, Display<NeoDeskComp>), String> {
    let source = match &config.wayland_socket {
        Some(name) => ListeningSocketSource::with_name(name)
            .map_err(|err| format!("failed to bind Wayland socket '{name}': {err}"))?,
        None => {
            ListeningSocketSource::new_auto().map_err(|err| format!("failed to bind auto Wayland socket: {err}"))?
        }
    };
    let socket_name = source.socket_name().to_string_lossy().into_owned();
    event_loop
        .handle()
        .insert_source(source, |stream, (), state| {
            let _ = state.display_handle.insert_client(stream, Arc::new(ClientState::default()));
        })
        .map_err(|err| format!("failed registering Wayland socket source: {err}"))?;
    Ok((socket_name, display))
}

/// Dispatch `neodesk-comp` using the configured [`BackendKind`].
///
/// # Errors
/// Returns a descriptive error string if display, sockets, or renderer initialization fails.
pub fn run(config: &CompConfig) -> Result<(), String> {
    let resolved = match config.backend {
        BackendKind::Auto => {
            let has_parent_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
                || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
            if has_parent_display { BackendKind::Nested } else { BackendKind::Drm }
        }
        other => other,
    };
    match resolved {
        BackendKind::Headless => run_headless(config),
        BackendKind::Nested => run_nested(config),
        BackendKind::Drm => drm::run_drm(config),
        BackendKind::Auto => unreachable!("BackendKind::Auto resolved above"),
    }
}

/// Open a hardware EGL `GlesRenderer` along with its DRM render node ID (for `zwp_linux_dmabuf_v1`
/// `default_feedback`, required by Mesa EGL OpenGL clients to bind hardware acceleration instead of
/// falling back to `llvmpipe`).
#[allow(unsafe_code)] // EGL display and renderer creation are `unsafe` in Smithay; the device outlives both here
fn hardware_gpu_renderer() -> Option<(GlesRenderer, Option<smithay::backend::drm::DrmNode>)> {
    use smithay::backend::drm::{DrmNode, NodeType};
    use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};

    let devices = EGLDevice::enumerate().ok()?;
    for device in devices {
        if device.is_software() {
            continue;
        }
        let node = device
            .drm_device_path()
            .ok()
            .and_then(|p| DrmNode::from_path(p).ok())
            .and_then(|n| n.node_with_type(NodeType::Render).and_then(Result::ok).or(Some(n)));
        // SAFETY: `device` is a live EGL device from enumeration; the display keeps what it needs alive.
        let Ok(display) = (unsafe { EGLDisplay::new(device) }) else { continue };
        let Ok(context) = EGLContext::new(&display) else { continue };
        // SAFETY: the context is fresh and owned by the renderer from here on.
        if let Ok(renderer) = unsafe { GlesRenderer::new(context) } {
            return Some((renderer, node));
        }
    }
    None
}

fn advertise_dmabuf(
    state: &mut NeoDeskComp,
    renderer: &GlesRenderer,
    render_node: Option<smithay::backend::drm::DrmNode>,
) {
    use smithay::backend::renderer::ImportDma as _;
    use smithay::wayland::dmabuf::DmabufFeedbackBuilder;

    let formats: Vec<_> = renderer.dmabuf_formats().into_iter().collect();
    if formats.is_empty() {
        return;
    }
    let global = if let Some(node) = render_node
        && let Ok(feedback) = DmabufFeedbackBuilder::new(node.dev_id(), formats.clone()).build()
    {
        state.dmabuf_state.create_global_with_default_feedback::<NeoDeskComp>(&state.display_handle, &feedback)
    } else {
        state.dmabuf_state.create_global::<NeoDeskComp>(&state.display_handle, formats)
    };
    state.dmabuf_global = Some(global);

    if state.drm_syncobj_state.is_none()
        && let Some(node) = render_node
        && let Some(dev_path) = node.dev_path()
        && let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&dev_path)
    {
        let fd =
            smithay::backend::drm::DrmDeviceFd::new(smithay::utils::DeviceFd::from(std::os::fd::OwnedFd::from(file)));
        if smithay::wayland::drm_syncobj::supports_syncobj_eventfd(&fd) {
            state.drm_syncobj_state =
                Some(smithay::wayland::drm_syncobj::DrmSyncobjState::new::<NeoDeskComp>(&state.display_handle, fd));
        }
    }
}

/// A GLES renderer on the first EGL device that can host one (a GPU render node or Mesa's software
/// rasteriser), or `None` when this machine has no usable EGL device. Headless window captures render with
/// it; backends with a display use their own renderer instead.
#[allow(unsafe_code)] // EGL display and renderer creation are `unsafe` in Smithay; the device outlives both here
pub(crate) fn software_renderer() -> Option<GlesRenderer> {
    use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};

    let devices = EGLDevice::enumerate().ok()?;
    for device in devices {
        // SAFETY: `device` is a live EGL device from enumeration; the display keeps what it needs alive.
        let Ok(display) = (unsafe { EGLDisplay::new(device) }) else { continue };
        let Ok(context) = EGLContext::new(&display) else { continue };
        // SAFETY: the context is fresh and owned by the renderer from here on.
        if let Ok(renderer) = unsafe { GlesRenderer::new(context) } {
            return Some(renderer);
        }
    }
    None
}

fn send_headless_frames(state: &mut NeoDeskComp) {
    let time = state.start_time.elapsed();
    let now: smithay::wayland::commit_timing::Timestamp = Clock::<Monotonic>::new().now().into();
    let no_throttle = Some(Duration::ZERO);
    let mut barrier_released = false;
    for output in state.outputs.iter().filter(|o| !state.protocols.is_output_powered_off(&o.name())) {
        for window in state.space.elements() {
            if let Some(surf) = window.wl_surface()
                && NeoDeskComp::release_surface_frame_barriers(&surf, now)
            {
                barrier_released = true;
            }
            window.send_frame(output, time, no_throttle, |_, _| Some(output.clone()));
        }
        if state.send_background_frames(output, time) | state.send_drag_picture_frame(output, time) {
            barrier_released = true;
        }
        let layer_map = layer_map_for_output(output);
        for layer in layer_map.layers() {
            if NeoDeskComp::release_surface_frame_barriers(layer.wl_surface(), now) {
                barrier_released = true;
            }
            layer.send_frame(output, time, no_throttle, |_, _| Some(output.clone()));
        }
        if let Some(ls) = state.lock_surfaces.get(&output.name()) {
            if NeoDeskComp::release_surface_frame_barriers(ls.wl_surface(), now) {
                barrier_released = true;
            }
            smithay::desktop::utils::send_frames_surface_tree(ls.wl_surface(), output, time, no_throttle, |_, _| {
                Some(output.clone())
            });
        }
    }
    if barrier_released {
        state.needs_redraw = true;
    }
}

/// Run `neodesk-comp` in pure headless mode (virtual output, full Wayland & IPC protocols, zero GPU required).
///
/// # Errors
/// Returns an error if sockets or the event loop cannot be initialised.
#[allow(clippy::too_many_lines)] // main headless Wayland event loop
pub fn run_headless(config: &CompConfig) -> Result<(), String> {
    let mut event_loop: EventLoop<'static, NeoDeskComp> =
        EventLoop::try_new().map_err(|err| format!("calloop init failed: {err}"))?;
    let display: Display<NeoDeskComp> = Display::new().map_err(|err| format!("Wayland display init failed: {err}"))?;
    let display_handle = display.handle();

    let (wayland_socket_name, display) = bind_wayland(config, display, &event_loop)?;
    let (control_path, events_path) = socket_paths(config, BackendKind::Headless)?;
    ipc::register_sockets(&event_loop.handle(), &control_path, &events_path)
        .map_err(|err| format!("IPC socket init failed: {err}"))?;

    let mut state = NeoDeskComp::new(
        display_handle,
        event_loop.handle(),
        event_loop.get_signal(),
        wayland_socket_name,
        control_path.clone(),
        events_path.clone(),
    );
    state.add_output(
        "HEADLESS-1",
        "NeoDesk Virtual Output",
        config.width,
        config.height,
        config.refresh_mhz,
        config.scale,
    );
    for (index, extra) in config.extra_outputs.iter().enumerate() {
        let name = format!("HEADLESS-{}", index + 2);
        state.add_output(&name, "NeoDesk Virtual Output", extra.width, extra.height, config.refresh_mhz, extra.scale);
    }

    // Lazily initialise the offscreen GLES renderer only when a client requests a capture/screencopy
    // so default headless sessions keep sub-15 ms startup and ~11 MiB RSS. When `NEODESK_HEADLESS_GPU=1`
    // is requested (matching `WLR_RENDERER=gles2` / `weston --use-gl`), advertise `zwp_linux_dmabuf_v1`
    // with `default_feedback` (render node dev_id) so Vulkan & OpenGL clients run zero-copy on GPU hardware.
    let mut capture_renderer = HeadlessCaptureRenderer::Uninit;
    if std::env::var("NEODESK_HEADLESS_GPU").is_ok_and(|v| v == "1") {
        if let Some((mut renderer, node)) = hardware_gpu_renderer() {
            advertise_dmabuf(&mut state, &renderer, node);
            let blur_shaders = crate::blur::BlurShaders::compile(&mut renderer).ok();
            capture_renderer = HeadlessCaptureRenderer::Ready { renderer: Box::new(renderer), blur_shaders };
        } else if let Some((renderer, _)) = ensure_software_renderer(&mut capture_renderer) {
            advertise_dmabuf(&mut state, renderer, None);
        }
    }
    if std::env::var("NEODESK_HEADLESS_XWAYLAND").is_ok_and(|v| v == "1") {
        let _ = crate::xwayland::start_xwayland(&mut state);
    }
    let mut cursor_cache = CursorThemeCache::with_preferences(&state.cursor_theme, state.cursor_size);

    // Dispatch and flush Wayland client messages directly inside the calloop wakeup callback
    // (0.00% idle CPU, minimal syscall overhead per roundtrip; `commit` sets `needs_redraw` on damage).
    let display = std::rc::Rc::new(std::cell::RefCell::new(display));
    let display_fd = display
        .borrow_mut()
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .map_err(|err| format!("could not clone display poll fd: {err}"))?;
    let disp_cb = std::rc::Rc::clone(&display);
    event_loop
        .handle()
        .insert_source(Generic::new(display_fd, Interest::READ, Mode::Level), move |_, _, state| {
            let mut disp = disp_cb.borrow_mut();
            let _ = disp.dispatch_clients(state);
            state.reap_dead_selections();
            let _ = disp.flush_clients();
            Ok(PostAction::Continue)
        })
        .map_err(|err| format!("failed registering display fd: {err}"))?;

    let mut greeter_child = if config.greeter {
        let child = spawn_greeter_child(&state, &config.startup_command);
        if child.is_none() && !config.startup_command.is_empty() {
            state.should_quit = true;
        }
        child
    } else {
        if !config.startup_command.is_empty() {
            state.spawn_client(&config.startup_command);
        }
        None
    };

    let mut last_frame =
        std::time::Instant::now().checked_sub(crate::FRAME_INTERVAL).unwrap_or_else(std::time::Instant::now);

    // Flush initial globals before entering epoll.
    let _ = display.borrow_mut().flush_clients();

    while !state.should_quit {
        if greeter_child_exited(&mut greeter_child) {
            state.should_quit = true;
            break;
        }
        if !state.windows.is_empty() || !state.lock_surfaces.is_empty() {
            state.space.refresh();
            state.popups.cleanup();
            state.prune_closed_windows();
            state.flush_expired_pending_tile_locations();
        }
        let mut frame_wait: Option<Duration> = None;
        if state.needs_redraw || state.has_active_window_transitions() {
            let elapsed = last_frame.elapsed();
            if elapsed >= crate::FRAME_INTERVAL {
                state.look_under_pointer();
                state.needs_redraw = false;
                last_frame = std::time::Instant::now();
                send_headless_frames(&mut state);
            } else {
                frame_wait = Some(crate::FRAME_INTERVAL.saturating_sub(elapsed));
            }
        }
        if !state.protocols.pending_captures.is_empty() || !state.pending_file_captures.is_empty() {
            if let Some((renderer, _)) = ensure_software_renderer(&mut capture_renderer) {
                if !state.protocols.pending_captures.is_empty() {
                    crate::capture_render::fulfill_pending_captures(&mut state, renderer);
                }
                if !state.pending_file_captures.is_empty() {
                    crate::capture_render::fulfill_pending_file_captures(&mut state, renderer);
                }
            } else {
                crate::capture_render::fail_pending_captures(&mut state, "no capture renderer on headless backend");
                crate::capture_render::fail_pending_file_captures(
                    &mut state,
                    "no capture renderer on headless backend",
                );
            }
        }
        if !state.protocols.pending_screencopies.is_empty() {
            match ensure_software_renderer(&mut capture_renderer) {
                Some((renderer, blur_shaders)) => {
                    crate::capture_render::fulfill_pending_screencopies(
                        &mut state,
                        renderer,
                        blur_shaders,
                        Some(&mut cursor_cache),
                    );
                }
                None => {
                    crate::capture_render::fail_pending_screencopies(
                        &mut state,
                        "no capture renderer on headless backend",
                    );
                }
            }
        }
        // The control socket injects keys and pointer moves without any window or frame: nothing may wait here for the
        // next thing that happens.
        let _ = display.borrow_mut().flush_clients();
        let timeout = match (frame_wait, greeter_child.is_some()) {
            (Some(w), true) => Some(w.min(crate::FRAME_INTERVAL)),
            (Some(w), false) => Some(w),
            (None, true) => Some(crate::FRAME_INTERVAL),
            (None, false) => None,
        };
        let _ = event_loop.dispatch(timeout, &mut state);
    }

    stop_greeter_child(&mut greeter_child);
    cleanup_sockets(&control_path, &events_path);
    Ok(())
}

enum HeadlessCaptureRenderer {
    Uninit,
    Ready { renderer: Box<GlesRenderer>, blur_shaders: Option<crate::blur::BlurShaders> },
    Unavailable,
}

fn ensure_software_renderer(
    slot: &mut HeadlessCaptureRenderer,
) -> Option<(&mut GlesRenderer, Option<&crate::blur::BlurShaders>)> {
    if matches!(slot, HeadlessCaptureRenderer::Uninit) {
        *slot = if let Some(mut renderer) = software_renderer() {
            let blur_shaders = crate::blur::BlurShaders::compile(&mut renderer).ok();
            HeadlessCaptureRenderer::Ready { renderer: Box::new(renderer), blur_shaders }
        } else {
            crate::log_line("headless: no EGL device can host a capture renderer; captures and screenshots will fail");
            HeadlessCaptureRenderer::Unavailable
        };
    }
    match slot {
        HeadlessCaptureRenderer::Ready { renderer, blur_shaders } => Some((renderer, blur_shaders.as_ref())),
        HeadlessCaptureRenderer::Uninit | HeadlessCaptureRenderer::Unavailable => None,
    }
}

/// Run `neodesk-comp` inside a nested desktop window (`winit` + OpenGL ES 2.0 `GlesRenderer`).
///
/// # Errors
/// Returns an error if the host window, OpenGL context, sockets, or event loop fail to initialise.
pub fn run_nested(config: &CompConfig) -> Result<(), String> {
    let mut event_loop: EventLoop<'static, NeoDeskComp> =
        EventLoop::try_new().map_err(|err| format!("calloop init failed: {err}"))?;
    let display: Display<NeoDeskComp> = Display::new().map_err(|err| format!("Wayland display init failed: {err}"))?;
    let display_handle = display.handle();

    let (wayland_socket_name, mut display) = bind_wayland(config, display, &event_loop)?;
    let (control_path, events_path) = socket_paths(config, BackendKind::Nested)?;
    ipc::register_sockets(&event_loop.handle(), &control_path, &events_path)
        .map_err(|err| format!("IPC socket init failed: {err}"))?;

    let (mut backend, mut winit_loop) =
        winit::init::<GlesRenderer>().map_err(|err| format!("winit backend init failed: {err:?}"))?;

    let initial_size = backend.window_size();
    let mut state = NeoDeskComp::new(
        display_handle,
        event_loop.handle(),
        event_loop.get_signal(),
        wayland_socket_name,
        control_path.clone(),
        events_path.clone(),
    );
    {
        use smithay::backend::drm::{DrmNode, NodeType};
        use smithay::backend::egl::EGLDevice;
        let node = EGLDevice::enumerate()
            .ok()
            .and_then(|devs| devs.into_iter().find(|d| !d.is_software()))
            .and_then(|d| d.drm_device_path().ok())
            .and_then(|p| DrmNode::from_path(p).ok())
            .and_then(|n| n.node_with_type(NodeType::Render).and_then(Result::ok).or(Some(n)));
        advertise_dmabuf(&mut state, backend.renderer(), node);
    }
    let output = state.add_output(
        "NESTED-1",
        "NeoDesk Nested Window",
        initial_size.w,
        initial_size.h,
        config.refresh_mhz,
        config.scale,
    );
    let blur_shaders = crate::blur::BlurShaders::compile(backend.renderer()).ok();
    if std::env::var("NEODESK_HEADLESS_XWAYLAND").is_ok_and(|v| v == "1") {
        let _ = crate::xwayland::start_xwayland(&mut state);
    }
    let mut cursor_cache = CursorThemeCache::with_preferences(&state.cursor_theme, state.cursor_size);

    if !config.startup_command.is_empty() {
        state.spawn_client(&config.startup_command);
    }

    while !state.should_quit {
        let status = winit_loop.dispatch_new_events(|event| handle_winit_event(&mut state, &output, event));
        if matches!(status, smithay::reexports::winit::event_loop::pump_events::PumpStatus::Exit(_)) {
            state.should_quit = true;
            break;
        }

        let _ = display.dispatch_clients(&mut state);
        state.reap_dead_selections();
        state.flush_expired_pending_tile_locations();
        state.space.refresh();
        state.popups.cleanup();
        state.prune_closed_windows();

        if state.needs_redraw
            || state.has_active_window_transitions()
            || !state.protocols.pending_captures.is_empty()
            || !state.pending_file_captures.is_empty()
            || !state.protocols.pending_screencopies.is_empty()
        {
            state.look_under_pointer();
            render_nested_frame(&mut backend, &mut state, &output, blur_shaders.as_ref(), &mut cursor_cache);
            state.needs_redraw = false;
        }

        let _ = display.flush_clients();
        let _ = event_loop.dispatch(Some(crate::FRAME_INTERVAL), &mut state);
    }

    cleanup_sockets(&control_path, &events_path);
    Ok(())
}

fn handle_winit_event(state: &mut NeoDeskComp, output: &Output, event: WinitEvent) {
    match event {
        WinitEvent::Resized { size, scale_factor } => {
            let mode = OutputMode { size, refresh: 60_000 };
            output.change_current_state(
                Some(mode),
                Some(Transform::Normal),
                Some(Scale::Fractional(scale_factor)),
                None,
            );
            state.relayout_workspace();
            state.needs_redraw = true;
        }
        WinitEvent::CloseRequested => {
            state.should_quit = true;
            state.loop_signal.stop();
        }
        WinitEvent::Redraw => {
            state.needs_redraw = true;
        }
        WinitEvent::Input(input_event) => dispatch_input(state, input_event, |_| {}),
        WinitEvent::Focus(_) => {}
    }
}

pub(crate) fn clamp_pointer(state: &NeoDeskComp, pos: Point<f64, Logical>) -> Point<f64, Logical> {
    let mut min_x = 0.0_f64;
    let mut min_y = 0.0_f64;
    let mut max_x = 1280.0_f64;
    let mut max_y = 800.0_f64;
    let mut first = true;
    for output in &state.outputs {
        if let Some(geo) = state.space.output_geometry(output) {
            let lx = f64::from(geo.loc.x);
            let ly = f64::from(geo.loc.y);
            let rx = f64::from(geo.loc.x + geo.size.w);
            let ry = f64::from(geo.loc.y + geo.size.h);
            if first {
                min_x = lx;
                min_y = ly;
                max_x = rx;
                max_y = ry;
                first = false;
            } else {
                min_x = min_x.min(lx);
                min_y = min_y.min(ly);
                max_x = max_x.max(rx);
                max_y = max_y.max(ry);
            }
        }
    }
    Point::from((pos.x.clamp(min_x, (max_x - 1.0).max(min_x)), pos.y.clamp(min_y, (max_y - 1.0).max(min_y))))
}

/// Hit-test active `xdg_popup`s attached to `root` (topmost child popup first), matching the exact
/// logical offset formula used during DRM/headless rendering (`PopupManager::popups_for_surface`
/// already yields child submenus before their parent popups).
pub(crate) fn popup_surface_under(
    root: &WlSurface,
    root_origin: Point<i32, Logical>,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    for (popup, popup_offset) in PopupManager::popups_for_surface(root) {
        let popup_origin = root_origin + popup_offset - popup.geometry().loc;
        if let Some((surf, surf_loc)) =
            under_from_surface_tree(popup.wl_surface(), pos - popup_origin.to_f64(), (0, 0), WindowSurfaceType::ALL)
        {
            return Some((surf, (popup_origin + surf_loc).to_f64()));
        }
    }
    None
}

/// Hit-test popups of all visible windows on the output at `pos` (topmost window first), returning the
/// hit popup surface, its global origin, and the owning window's address if managed.
pub(crate) fn window_popup_under_on_output(
    state: &NeoDeskComp,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>, Option<String>)> {
    let output = state.output_at(pos);
    for window in state.space.elements().rev() {
        if let Some(ref out) = output
            && !state.window_belongs_to_output(window, out)
        {
            continue;
        }
        let Some(win_loc) = state.space.element_location(window) else {
            continue;
        };
        let Some(root) = window.wl_surface() else {
            continue;
        };
        // `popup_offset` from `PopupManager::popups_for_surface` is relative to the parent window's
        // window-geometry origin (`win_loc`), NOT its unclipped surface origin (`win_loc - geo.loc`).
        if let Some((surf, surf_origin)) = popup_surface_under(&root, win_loc, pos) {
            let addr = state.windows.iter().find(|m| m.window == *window).map(|m| m.address.clone());
            return Some((surf, surf_origin, addr));
        }
    }
    None
}

/// The popups (menus, tooltips) of all windows on `output` and where their surfaces are, the front ones first. A window
/// that is moving to its place takes them along.
pub(crate) fn window_popups_front_to_back(
    state: &NeoDeskComp,
    output: &Output,
) -> Vec<(PopupKind, Point<i32, Logical>)> {
    let now = std::time::Instant::now();
    let mut popups = Vec::new();
    for window in state.space.elements().rev().filter(|window| state.window_belongs_to_output(window, output)) {
        let (Some(location), Some(surface)) = (state.space.element_location(window), window.wl_surface()) else {
            continue;
        };
        let managed = state.windows.iter().find(|managed| managed.window == *window && !managed.fullscreen);
        let origin = managed.and_then(|managed| managed.active_visual_rect(now)).map_or(location, |rect| rect.loc);
        popups.extend(PopupManager::popups_for_surface(&surface).map(|(popup, offset)| {
            let location = origin + offset - popup.geometry().loc;
            (popup, location)
        }));
    }
    popups
}

/// Layer namespace for the NeoDesk Polkit administrator authentication modal, which must always
/// stack above Settings and other `Layer::Overlay` sheets for rendering, pointer hits, and keyboard focus.
const POLKIT_LAYER_NAMESPACE: &str = "neodesk-polkit";

/// Layer namespace of the on-screen keyboard. It never takes the keyboard focus, and it has to be usable in every
/// other overlay, the password prompt included (`#167`).
const KEYBOARD_LAYER_NAMESPACE: &str = "neodesk-osk";

/// Return all mapped layer surfaces on `target` ordered strictly front-to-back (topmost first).
///
/// The panel that was opened last is in front, not the one that was created last: the dock exists from the start of
/// the session (`#471`).
///
/// On `Layer::Overlay`, `neodesk-polkit` always precedes every other overlay so an authentication
/// modal opened from Settings (which is itself a full-screen `Layer::Overlay`) is guaranteed to
/// render on top, receive clicks, and keep exclusive keyboard focus even while Settings repaints.
/// Only the on-screen keyboard is in front of it, so that it can type the password.
pub(crate) fn ordered_layers_front_to_back(
    map: &smithay::desktop::LayerMap,
    target: Layer,
) -> Vec<&smithay::desktop::LayerSurface> {
    let mut ordered: Vec<&smithay::desktop::LayerSurface> = map.layers_on(target).rev().collect();
    ordered.sort_by_cached_key(|layer| layer_order(target, layer));
    ordered
}

/// Where `layer` is among the surfaces on `target`; the lowest is in front.
fn layer_order(target: Layer, layer: &smithay::desktop::LayerSurface) -> (u8, std::cmp::Reverse<u64>) {
    (layer_rank(target, layer), std::cmp::Reverse(crate::handlers::panel_opened_at(layer)))
}

/// The rank of `layer` among the surfaces on `target`; the lowest is in front.
fn layer_rank(target: Layer, layer: &smithay::desktop::LayerSurface) -> u8 {
    match (target, layer.namespace()) {
        (Layer::Overlay, KEYBOARD_LAYER_NAMESPACE) => 0,
        (Layer::Overlay, POLKIT_LAYER_NAMESPACE) => 1,
        _ => 2,
    }
}

/// What a layer surface brings to the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayerPart {
    /// Its popups: menus and tooltips.
    Popups,
    /// The bar or panel itself.
    Surface,
}

/// Everything on `target`, strictly front-to-back: the popups of all surfaces of one rank, then these surfaces. So a
/// tooltip of the bar is in front of the strip below the bar, but nothing gets in front of the password prompt.
///
/// Drawing, clicks and the keyboard focus all follow this one order.
pub(crate) fn layer_parts_front_to_back(
    map: &smithay::desktop::LayerMap,
    target: Layer,
) -> Vec<(&smithay::desktop::LayerSurface, LayerPart)> {
    ordered_layers_front_to_back(map, target)
        .chunk_by(|a, b| layer_rank(target, a) == layer_rank(target, b))
        .flat_map(|rank| {
            let part = |part| rank.iter().map(move |layer| (*layer, part));
            part(LayerPart::Popups).chain(part(LayerPart::Surface))
        })
        .collect()
}

/// The layers in front of the windows on `output` and those behind them, each from the front to the back. A fullscreen
/// window covers the bar and the resting dock, which are on the top layer.
///
/// Drawing, clicks and the keyboard focus all follow this one order.
pub(crate) fn layers_around_windows_on(state: &NeoDeskComp, output: &Output) -> (&'static [Layer], &'static [Layer]) {
    if state.panels_are_covered(output) {
        (&[Layer::Overlay], &[Layer::Top, Layer::Bottom, Layer::Background])
    } else {
        (&[Layer::Overlay, Layer::Top], &[Layer::Bottom, Layer::Background])
    }
}

/// [`layers_around_windows_on`] the output at `pos`.
pub(crate) fn layers_around_windows(
    state: &NeoDeskComp,
    pos: Point<f64, Logical>,
) -> (&'static [Layer], &'static [Layer]) {
    state.output_at(pos).map_or((&[], &[]), |output| layers_around_windows_on(state, &output))
}

/// Return the single highest-priority mapped (`has_buffer`) layer surface requesting exclusive
/// keyboard focus across `Layer::Overlay` (with `neodesk-polkit` highest) and `Layer::Top`.
pub(crate) fn topmost_exclusive_layer(state: &NeoDeskComp) -> Option<WlSurface> {
    front_panel(state, |_, wants| wants == KeyboardInteractivity::Exclusive)
}

/// The part of the desktop that gets the keyboard: the one in front of all that have it to themselves, `opened`, which
/// the user opened just now, or the one that has it already, like the open dock.
pub(crate) fn panel_for_the_keyboard(state: &NeoDeskComp, opened: Option<&WlSurface>) -> Option<WlSurface> {
    let focus = state.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus());
    let focused = focus.as_ref().and_then(WaylandFocus::wl_surface);
    let chosen = opened.or(focused.as_deref());
    front_panel(state, |panel, wants| match wants {
        KeyboardInteractivity::Exclusive => true,
        KeyboardInteractivity::OnDemand => chosen == Some(panel),
        KeyboardInteractivity::None => false,
    })
}

/// The panel in front of all others on every screen that the user sees and that `is_meant` is true for. One that a
/// fullscreen window covers is not seen.
fn front_panel(state: &NeoDeskComp, is_meant: impl Fn(&WlSurface, KeyboardInteractivity) -> bool) -> Option<WlSurface> {
    let is_shown = |surface: &WlSurface| {
        smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| s.buffer().is_some())
            .unwrap_or(false)
    };
    [Layer::Overlay, Layer::Top].into_iter().find_map(|target| {
        let in_front_of_windows = |output: &&Output| layers_around_windows_on(state, output).0.contains(&target);
        let front_of_each_output = state.outputs.iter().filter(in_front_of_windows).filter_map(|output| {
            let map = layer_map_for_output(output);
            let layers = ordered_layers_front_to_back(&map, target);
            let panel = layers.into_iter().find(|layer| {
                is_meant(layer.wl_surface(), layer.cached_state().keyboard_interactivity)
                    && is_shown(layer.wl_surface())
            })?;
            Some((layer_order(target, panel), panel.wl_surface().clone()))
        });
        front_of_each_output.min_by_key(|(order, _)| *order).map(|(_, surface)| surface)
    })
}

/// The surface of this part of `layer` under `pos`, and its global origin.
fn layer_part_under(
    layer: &smithay::desktop::LayerSurface,
    part: LayerPart,
    layer_origin: Point<i32, Logical>,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    match part {
        LayerPart::Popups => popup_surface_under(layer.wl_surface(), layer_origin, pos),
        LayerPart::Surface => {
            let types = WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE;
            let (surface, at) = layer.surface_under(pos - layer_origin.to_f64(), types)?;
            Some((surface, (layer_origin + at).to_f64()))
        }
    }
}

/// Hit-test a `wlr-layer-shell` layer (and its `xdg_popup`s) on the output containing `pos`, respecting
/// each surface's input region in strict front-to-back stacking order.
pub(crate) fn layer_surface_under(
    state: &NeoDeskComp,
    pos: Point<f64, Logical>,
    target_layer: Layer,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    for output in &state.outputs {
        let Some(out_geo) = state.space.output_geometry(output) else {
            continue;
        };
        if !out_geo.to_f64().contains(pos) {
            continue;
        }
        let map = layer_map_for_output(output);
        for (layer, part) in layer_parts_front_to_back(&map, target_layer) {
            let Some(layer_geo) = map.layer_geometry(layer) else {
                continue;
            };
            if let Some(hit) = layer_part_under(layer, part, out_geo.loc + layer_geo.loc, pos) {
                return Some(hit);
            }
        }
    }
    None
}

/// Hit-test a `wlr-layer-shell` layer (or its popups) in strict front-to-back stacking order and return
/// its toplevel surface plus keyboard interactivity mode.
pub(crate) fn layer_focus_under(
    state: &NeoDeskComp,
    pos: Point<f64, Logical>,
    target_layer: Layer,
) -> Option<(WlSurface, KeyboardInteractivity)> {
    for output in &state.outputs {
        let Some(out_geo) = state.space.output_geometry(output) else {
            continue;
        };
        if !out_geo.to_f64().contains(pos) {
            continue;
        }
        let map = layer_map_for_output(output);
        for (layer, part) in layer_parts_front_to_back(&map, target_layer) {
            let Some(layer_geo) = map.layer_geometry(layer) else {
                continue;
            };
            if layer_part_under(layer, part, out_geo.loc + layer_geo.loc, pos).is_some() {
                return Some((layer.wl_surface().clone(), layer.cached_state().keyboard_interactivity));
            }
        }
    }
    None
}

/// The surface under `pos` (layer, window popup, window or lock surface) and its origin in global coordinates.
pub(crate) fn surface_under(state: &NeoDeskComp, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
    if state.is_locked() {
        // Each monitor has its own lock surface, placed at that monitor's origin.
        let output = state.output_at(pos)?;
        let origin = state.space.output_geometry(&output)?.loc.to_f64();
        return state.lock_surfaces.get(&output.name()).map(|ls| (ls.wl_surface().clone(), origin));
    }
    let (in_front, behind) = layers_around_windows(state, pos);
    for layer in in_front {
        if let Some(hit) = layer_surface_under(state, pos, *layer) {
            return Some(hit);
        }
    }
    // Check window popups (dropdowns, menus, comboboxes) before window bodies so popups extending
    // beyond their parent window's rectangle still receive hover and click events.
    if let Some((surf, origin, _)) = window_popup_under_on_output(state, pos) {
        return Some((surf, origin));
    }
    if let Some((window, loc)) = state.window_under_on_output(pos)
        && let Some((surf, surf_loc)) = window.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL)
    {
        return Some((surf, (loc + surf_loc).to_f64()));
    }
    for layer in behind {
        if let Some(hit) = layer_surface_under(state, pos, *layer) {
            return Some(hit);
        }
    }
    None
}

/// Read the logical hotspot `(x, y)` attached to a client-provided cursor `WlSurface`.
pub(crate) fn surface_cursor_hotspot(surface: &WlSurface) -> Point<i32, Logical> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<CursorImageSurfaceData>()
            .and_then(|d| d.lock().ok())
            .map_or_else(|| Point::from((0, 0)), |attrs| attrs.hotspot)
    })
}

fn handle_keyboard_input<B: InputBackend>(
    state: &mut NeoDeskComp,
    event: &B::KeyboardKeyEvent,
    on_vt_switch: impl FnMut(i32),
) {
    let time = InputEventTrait::time(event);
    let key_state = event.state();
    let keycode = event.key_code();
    state.dispatch_keyboard_key(keycode, key_state, time, true, on_vt_switch);
}

/// Dispatch any Smithay [`InputEvent`] (shared by both `--nested` winit and bare-metal `--drm` libinput).
#[allow(clippy::too_many_lines)]
pub(crate) fn dispatch_input<B: InputBackend>(
    state: &mut NeoDeskComp,
    event: InputEvent<B>,
    on_vt_switch: impl FnMut(i32),
) {
    if state.only_wakes(&event) {
        return;
    }
    match event {
        InputEvent::Keyboard { event } => handle_keyboard_input::<B>(state, &event, on_vt_switch),
        InputEvent::PointerMotion { event } => {
            let delta = event.delta();
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time(&event);
            if state.active_grab.is_some() {
                let prev_output = state.output_at_point(state.pointer_location);
                let pos = clamp_pointer(state, state.pointer_location + delta);
                state.pointer_location = pos;
                if state.output_at_point(pos) != prev_output {
                    state.sync_cursor_surface_output();
                }
                state.update_window_grab();
                return;
            }
            // Enforce active `zwp_pointer_constraints_v1` lock/confinement on the focused surface (`H4`, Pass 4 A & E).
            // Never call `get_parent` / `surface_origin_logical` inside `with_pointer_constraint` (which holds
            // the surface's mutex — doing so deadlocks!). Also deactivate if the surface lost keyboard focus.
            let focused_surface = state.seat.get_pointer().and_then(|p| p.current_focus());
            let kb_focused_root = state
                .seat
                .get_keyboard()
                .and_then(|k| k.current_focus())
                .and_then(|t| t.wl_surface().map(std::borrow::Cow::into_owned));
            let mut pointer_locked = false;
            let mut pointer_confined = false;
            if let (Some(pointer), Some(focused)) = (state.seat.get_pointer(), focused_surface.as_ref()) {
                let under_now = surface_under(state, state.pointer_location);
                let still_under = under_now.as_ref().is_some_and(|(s, _)| s.id() == focused.id());
                let kb_matches = kb_focused_root.as_ref().is_some_and(|kb| {
                    let mut root = focused.clone();
                    while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                        root = parent;
                    }
                    root.id() == kb.id()
                });
                with_pointer_constraint(focused, &pointer, |constraint| {
                    if let Some(constraint) = constraint
                        && constraint.is_active()
                    {
                        if !still_under || !kb_matches {
                            constraint.deactivate();
                        } else {
                            match &*constraint {
                                PointerConstraint::Locked(_) => pointer_locked = true,
                                PointerConstraint::Confined(_) => pointer_confined = true,
                            }
                        }
                    }
                });
            }
            let confined_bounds = if pointer_confined {
                focused_surface.as_ref().and_then(|focused| {
                    let origin = surface_origin_logical(state, focused)?;
                    let size = surface_size_logical(state, focused)?;
                    Some(Rectangle::new(origin, size))
                })
            } else {
                None
            };
            if pointer_locked {
                if let Some(pointer) = state.seat.get_pointer() {
                    let under = surface_under(state, state.pointer_location);
                    pointer.relative_motion(
                        state,
                        under,
                        &RelativeMotionEvent {
                            delta,
                            delta_unaccel: event.delta_unaccel(),
                            time: InputEventTrait::time(&event),
                        },
                    );
                    pointer.frame(state);
                }
                return;
            }
            let prev_output = state.output_at_point(state.pointer_location);
            let mut pos = clamp_pointer(state, state.pointer_location + delta);
            if let Some(bounds) = confined_bounds {
                let max_x = (bounds.loc.x + bounds.size.w - 1.0).max(bounds.loc.x);
                let max_y = (bounds.loc.y + bounds.size.h - 1.0).max(bounds.loc.y);
                pos = Point::from((pos.x.clamp(bounds.loc.x, max_x), pos.y.clamp(bounds.loc.y, max_y)));
            }
            state.pointer_location = pos;
            if state.output_at_point(pos) != prev_output {
                state.sync_cursor_surface_output();
            }
            state.update_border_hover_cursor();
            let under = surface_under(state, pos);
            let next_focus_id = under.as_ref().map(|(s, _)| s.id());
            let prev_focus_id = focused_surface.as_ref().map(Resource::id);
            if next_focus_id != prev_focus_id {
                state.smooth_scroller.cancel();
            }
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.motion(state, under.clone(), &MotionEvent { location: pos, serial, time });
                // Only activate a pointer constraint when the surface also owns keyboard focus (`E`).
                if let (Some((surf, _)), Some(kb)) = (under.as_ref(), kb_focused_root.as_ref()) {
                    let mut root = surf.clone();
                    while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                        root = parent;
                    }
                    if root.id() == kb.id() {
                        with_pointer_constraint(surf, &pointer, |c| {
                            if let Some(c) = c
                                && !c.is_active()
                            {
                                c.activate();
                            }
                        });
                    }
                }
                pointer.relative_motion(
                    state,
                    under,
                    &RelativeMotionEvent {
                        delta,
                        delta_unaccel: event.delta_unaccel(),
                        time: InputEventTrait::time(&event),
                    },
                );
                pointer.frame(state);
            }
            state.needs_redraw = true;
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let output_geo = state
                .outputs
                .first()
                .and_then(|o| state.space.output_geometry(o))
                .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
            let prev_output = state.output_at_point(state.pointer_location);
            let pos = clamp_pointer(state, event.position_transformed(output_geo.size) + output_geo.loc.to_f64());
            state.pointer_location = pos;
            if state.output_at_point(pos) != prev_output {
                state.sync_cursor_surface_output();
            }
            if state.active_grab.is_some() {
                state.update_window_grab();
                return;
            }
            state.update_border_hover_cursor();
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time(&event);
            let under = surface_under(state, pos);
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.motion(state, under, &MotionEvent { location: pos, serial, time });
                pointer.frame(state);
            }
            state.needs_redraw = true;
        }
        InputEvent::PointerButton { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time(&event);
            let button = event.button_code();
            let bstate = event.state();
            if bstate == ButtonState::Released
                && state.active_grab.as_ref().is_some_and(|g| g.button.is_none_or(|b| b == button))
            {
                state.end_window_grab();
                // Still forward the release to Smithay so `pressed_buttons` stays synchronized after
                // client-initiated move/resize grabs (`H5` follow-up).
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.button(state, &ButtonEvent { button, state: bstate, serial, time });
                    pointer.frame(state);
                }
                state.needs_redraw = true;
                return;
            }
            if bstate == ButtonState::Pressed {
                let pos = state.pointer_location;
                state.close_menus_for_press(pos);
                if state.try_begin_pointer_grab(button) {
                    return;
                }
                focus_at(state, pos);
                let under = surface_under(state, pos);
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.motion(state, under, &MotionEvent { location: pos, serial, time });
                }
            }
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.button(state, &ButtonEvent { button, state: bstate, serial, time });
                pointer.frame(state);
            }
            state.needs_redraw = true;
        }
        InputEvent::PointerAxis { event } => {
            let source = event.source();
            let time = InputEventTrait::time(&event);
            let raw_v120_h = event.amount_v120(Axis::Horizontal);
            let raw_v120_v = event.amount_v120(Axis::Vertical);
            let is_wheel = matches!(source, AxisSource::Wheel | AxisSource::WheelTilt);
            let turn = |axis, units: Option<f64>| Turn::new(event.amount(axis).unwrap_or(0.0), units.unwrap_or(0.0));
            let (x, y) = (turn(Axis::Horizontal, raw_v120_h), turn(Axis::Vertical, raw_v120_v));
            if is_wheel && state.input_prefs.smooth_scroll && !(x.is_zero() && y.is_zero()) {
                enqueue_smooth_wheel(state, x, y, time);
            } else {
                let (mut h, mut v) = (x.px, y.px);
                if !is_wheel {
                    let factor = state.input_prefs.touchpad_scroll_factor;
                    h *= factor;
                    v *= factor;
                }
                let mut frame = AxisFrame::new(time).source(source);
                if h != 0.0 {
                    frame = frame.value(Axis::Horizontal, h);
                }
                if v != 0.0 {
                    frame = frame.value(Axis::Vertical, v);
                }
                #[allow(clippy::cast_possible_truncation)]
                if is_wheel {
                    if let Some(d) = raw_v120_h.filter(|d| *d != 0.0) {
                        frame = frame.v120(Axis::Horizontal, d.round() as i32);
                    }
                    if let Some(d) = raw_v120_v.filter(|d| *d != 0.0) {
                        frame = frame.v120(Axis::Vertical, d.round() as i32);
                    }
                }
                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.axis(state, frame);
                    pointer.frame(state);
                }
            }
        }
        InputEvent::GestureSwipeBegin { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let fingers = event.fingers();
            if fingers == 3 {
                state.touchpad_swipe = Some((fingers, 0.0, 0.0));
            }
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_swipe_begin(
                    state,
                    &GestureSwipeBeginEvent { serial, time: InputEventTrait::time(&event), fingers },
                );
            }
        }
        InputEvent::GestureSwipeUpdate { event } => {
            let delta = event.delta();
            if let Some((_, dx, dy)) = state.touchpad_swipe.as_mut() {
                *dx += delta.x;
                *dy += delta.y;
            }
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_swipe_update(
                    state,
                    &GestureSwipeUpdateEvent { time: InputEventTrait::time(&event), delta },
                );
            }
        }
        InputEvent::GestureSwipeEnd { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let cancelled = event.cancelled();
            if let Some((3, dx, dy)) = state.touchpad_swipe.take()
                && !cancelled
                && !state.is_locked()
            {
                if state.input_prefs.workspace_swipe && dx.abs() >= 60.0 && dx.abs() > dy.abs() {
                    state.step_workspace(if dx < 0.0 { 1 } else { -1 });
                } else if dy <= -60.0 && dy.abs() > dx.abs() {
                    state.spawn_action("neodesk overview");
                } else if dy >= 60.0 && dy.abs() > dx.abs() {
                    state.spawn_action("neodesk dock");
                }
            }
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_swipe_end(
                    state,
                    &GestureSwipeEndEvent { serial, time: InputEventTrait::time(&event), cancelled },
                );
            }
        }
        InputEvent::GesturePinchBegin { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_pinch_begin(
                    state,
                    &GesturePinchBeginEvent { serial, time: InputEventTrait::time(&event), fingers: event.fingers() },
                );
            }
        }
        InputEvent::GesturePinchUpdate { event } => {
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_pinch_update(
                    state,
                    &GesturePinchUpdateEvent {
                        time: InputEventTrait::time(&event),
                        delta: event.delta(),
                        scale: event.scale(),
                        rotation: event.rotation(),
                    },
                );
            }
        }
        InputEvent::GesturePinchEnd { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_pinch_end(
                    state,
                    &GesturePinchEndEvent { serial, time: InputEventTrait::time(&event), cancelled: event.cancelled() },
                );
            }
        }
        InputEvent::GestureHoldBegin { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_hold_begin(
                    state,
                    &GestureHoldBeginEvent { serial, time: InputEventTrait::time(&event), fingers: event.fingers() },
                );
            }
        }
        InputEvent::GestureHoldEnd { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.gesture_hold_end(
                    state,
                    &GestureHoldEndEvent { serial, time: InputEventTrait::time(&event), cancelled: event.cancelled() },
                );
            }
        }
        InputEvent::TouchDown { event } => crate::touch::down::<B>(state, &event),
        InputEvent::TouchMotion { event } => crate::touch::motion::<B>(state, &event),
        InputEvent::TouchUp { event } => crate::touch::up::<B>(state, &event),
        InputEvent::TouchCancel { .. } => crate::touch::cancel(state),
        InputEvent::TouchFrame { .. } => crate::touch::frame(state),
        InputEvent::TabletToolAxis { event } => handle_tablet_axis::<B>(state, &event),
        InputEvent::TabletToolProximity { event } => handle_tablet_proximity::<B>(state, &event),
        InputEvent::TabletToolTip { event } => handle_tablet_tip::<B>(state, &event),
        InputEvent::TabletToolButton { event } => handle_tablet_button::<B>(state, &event),
        _ => {}
    }
}

/// The input time `passed` after `time`.
pub(crate) fn later(time: InputTime, passed: Duration) -> InputTime {
    InputTime::from_micros(time.micros().saturating_add(u64::try_from(passed.as_micros()).unwrap_or(0)))
}

/// Let the page glide after a turn of the wheel (`H235`): the first step goes out now, a timer sends the others.
pub fn enqueue_smooth_wheel(state: &mut NeoDeskComp, x: Turn, y: Turn, time: InputTime) {
    let base_instant = std::time::Instant::now();
    let (step, should_arm) = state.smooth_scroller.enqueue(x, y, base_instant);
    emit_smooth_scroll_step(state, step, time);
    if should_arm {
        let _ = state.loop_handle.insert_source(
            smithay::reexports::calloop::timer::Timer::from_duration(crate::smooth_scroll::SMOOTH_SCROLL_TICK),
            move |_, &mut (), comp| {
                if !comp.input_prefs.smooth_scroll || comp.is_locked() {
                    comp.smooth_scroller.cancel();
                    return smithay::reexports::calloop::timer::TimeoutAction::Drop;
                }
                let step = comp.smooth_scroller.tick(std::time::Instant::now());
                emit_smooth_scroll_step(comp, step, later(time, base_instant.elapsed()));
                if step.keep_running {
                    smithay::reexports::calloop::timer::TimeoutAction::ToDuration(
                        crate::smooth_scroll::SMOOTH_SCROLL_TICK,
                    )
                } else {
                    smithay::reexports::calloop::timer::TimeoutAction::Drop
                }
            },
        );
    }
}

fn surface_origin_logical(state: &NeoDeskComp, surface: &WlSurface) -> Option<Point<f64, Logical>> {
    let mut root = surface.clone();
    while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
        root = parent;
    }
    state
        .windows
        .iter()
        .find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root.id()))
        .and_then(|m| state.space.element_geometry(&m.window))
        .map(|g| g.loc.to_f64())
}

fn surface_size_logical(state: &NeoDeskComp, surface: &WlSurface) -> Option<smithay::utils::Size<f64, Logical>> {
    let mut root = surface.clone();
    while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
        root = parent;
    }
    state
        .windows
        .iter()
        .find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root.id()))
        .and_then(|m| state.space.element_geometry(&m.window))
        .map(|g| g.size.to_f64())
}

fn emit_smooth_scroll_step(state: &mut NeoDeskComp, step: crate::smooth_scroll::ScrollStep, time: InputTime) {
    if !step.has_events() {
        return;
    }
    // What a high-resolution wheel sends: never pixels without wheel units, and no stop (#406).
    let mut frame = AxisFrame::new(time).source(AxisSource::Wheel);
    if step.v120_x != 0 {
        frame = frame.value(Axis::Horizontal, step.dx).v120(Axis::Horizontal, step.v120_x);
    }
    if step.v120_y != 0 {
        frame = frame.value(Axis::Vertical, step.dy).v120(Axis::Vertical, step.v120_y);
    }
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.axis(state, frame);
        pointer.frame(state);
    }
}

fn tablet_pos<B: InputBackend, E: AbsolutePositionEvent<B>>(state: &NeoDeskComp, event: &E) -> Point<f64, Logical> {
    let explicit_output = (!state.input_prefs.tablet_output.is_empty())
        .then(|| state.outputs.iter().find(|o| o.name() == state.input_prefs.tablet_output).cloned())
        .flatten();
    let output_geo = explicit_output
        .or_else(|| state.focused_output())
        .or_else(|| state.outputs.first().cloned())
        .as_ref()
        .and_then(|o| state.space.output_geometry(o))
        .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
    clamp_pointer(state, event.position_transformed(output_geo.size) + output_geo.loc.to_f64())
}

/// The axes of `event` that changed, with the user's pressure curve and tilt setting applied.
fn tablet_axes<B: InputBackend, E: TabletToolEvent<B>>(state: &NeoDeskComp, event: &E) -> TabletAxisFrame {
    TabletAxisFrame {
        pressure: event.pressure_has_changed().then(|| state.input_prefs.tablet_pressure_curve.apply(event.pressure())),
        distance: event.distance_has_changed().then(|| event.distance()),
        tilt: (state.input_prefs.tablet_tilt_enabled && event.tilt_has_changed()).then(|| event.tilt()),
        rotation: event.rotation_has_changed().then(|| event.rotation()),
        slider: event.slider_has_changed().then(|| event.slider_position()),
        wheel: event.wheel_has_changed().then(|| (event.wheel_delta(), event.wheel_delta_discrete())),
    }
}

/// The tool of `event`, which is made known to the apps when it is new.
fn tablet_tool<B: InputBackend, E: TabletToolEvent<B>>(
    state: &mut NeoDeskComp,
    event: &E,
) -> TabletToolHandle<NeoDeskComp> {
    let tablet_seat = state.seat.tablet_seat();
    let descriptor = event.tool();
    tablet_seat.get_tool(&descriptor).unwrap_or_else(|| {
        let display = state.display_handle.clone();
        tablet_seat.add_wp_tool(state, &display, &descriptor)
    })
}

/// The tool of `event` comes close to its tablet at `pos`.
fn tablet_tool_in<B: InputBackend, E: TabletToolEvent<B>>(
    state: &mut NeoDeskComp,
    event: &E,
    pos: Point<f64, Logical>,
) {
    let tool = tablet_tool::<B, _>(state, event);
    let tablet_seat = state.seat.tablet_seat();
    let descriptor = TabletDescriptor::from(&event.device());
    let tablet = tablet_seat
        .get_tablet(&descriptor)
        .unwrap_or_else(|| tablet_seat.add_wp_tablet(&state.display_handle, &descriptor));
    let axis = Some(tablet_axes::<B, _>(state, event));
    let under = surface_under(state, pos);
    let serial = SERIAL_COUNTER.next_serial();
    tool.proximity_in(state, under, tablet, &ProximityInEvent { location: pos, axis, serial, time: event.time() });
    tool.frame(state, event.time());
}

fn handle_tablet_proximity<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TabletToolProximityEvent) {
    state.pen_is_near = event.state() == ProximityState::In;
    match event.state() {
        ProximityState::In => {
            let pos = tablet_pos::<B, _>(state, event);
            state.pointer_location = pos;
            tablet_tool_in::<B, _>(state, event, pos);
        }
        ProximityState::Out => {
            let tool = tablet_tool::<B, _>(state, event);
            let serial = SERIAL_COUNTER.next_serial();
            tool.proximity_out(state, &ProximityOutEvent { serial, time: event.time() });
            tool.frame(state, event.time());
        }
    }
    state.needs_redraw = true;
}

fn handle_tablet_axis<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TabletToolAxisEvent) {
    let pos = tablet_pos::<B, _>(state, event);
    state.pointer_location = pos;
    let tool = tablet_tool::<B, _>(state, event);
    let axes = tablet_axes::<B, _>(state, event);
    tool.axis(state, axes);
    let under = surface_under(state, pos);
    let serial = SERIAL_COUNTER.next_serial();
    tool.motion(state, under, &TabletMotionEvent { location: pos, serial, time: event.time() });
    tool.frame(state, event.time());
    state.needs_redraw = true;
}

fn handle_tablet_tip<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TabletToolTipEvent) {
    let tool = tablet_tool::<B, _>(state, event);
    let serial = SERIAL_COUNTER.next_serial();
    let time = event.time();
    match event.tip_state() {
        TabletToolTipState::Down => {
            let pos = tablet_pos::<B, _>(state, event);
            state.pointer_location = pos;
            focus_at(state, pos);
            tool.down(state, &TabletDownEvent { serial, time });
        }
        TabletToolTipState::Up => tool.up(state, &TabletUpEvent { serial, time }),
    }
    tool.frame(state, time);
    state.needs_redraw = true;
}

fn handle_tablet_button<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TabletToolButtonEvent) {
    let tool = tablet_tool::<B, _>(state, event);
    let serial = SERIAL_COUNTER.next_serial();
    let (button, time) = (event.button(), event.time());
    tool.button(state, &TabletButtonEvent { serial, button, state: event.button_state(), time });
    tool.frame(state, time);
    state.needs_redraw = true;
}

/// Draw `output` into the nested desktop's own window: the same picture as a screenshot of it, without the pointer,
/// which the host's desktop draws.
fn render_nested_frame(
    backend: &mut winit::WinitGraphicsBackend<GlesRenderer>,
    state: &mut NeoDeskComp,
    output: &Output,
    blur_shaders: Option<&crate::blur::BlurShaders>,
    cursor_cache: &mut CursorThemeCache,
) {
    let size = backend.window_size();
    let damage = Rectangle::from_size(size);
    let Ok((renderer, mut framebuffer)) = backend.bind() else {
        crate::capture_render::fail_pending_captures(state, "nested renderer bind failed");
        crate::capture_render::fail_pending_file_captures(state, "nested renderer bind failed");
        crate::capture_render::fail_pending_screencopies(state, "nested renderer bind failed");
        return;
    };
    if !state.protocols.pending_captures.is_empty() {
        crate::capture_render::fulfill_pending_captures(state, renderer);
    }
    if !state.pending_file_captures.is_empty() {
        crate::capture_render::fulfill_pending_file_captures(state, renderer);
    }
    if !state.protocols.pending_screencopies.is_empty() {
        crate::capture_render::fulfill_pending_screencopies(state, renderer, blur_shaders, Some(cursor_cache));
    }
    // OpenGL counts a window's rows from the bottom. Only this drawing is turned over: the apps and the screenshots see
    // an upright output.
    let scale = output.current_scale().fractional_scale();
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Flipped180);
    if state.is_locked() {
        // Atomic lock screen guarantee: nothing but the lock screen is drawn while locked, no window and no panel.
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            state.lock_surfaces.get(&output.name()).map_or_default(|ls| {
                smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                    renderer,
                    ls.wl_surface(),
                    (0, 0),
                    scale,
                    1.0,
                    smithay::backend::renderer::element::Kind::Unspecified,
                )
            });
        let _ = tracker.render_output(renderer, &mut framebuffer, 0, &elements, Color32F::from(LOCKED_BLACK_RGBA));
    } else {
        let clear = Color32F::from(state.effects.backdrop_rgba);
        let (elements, _) = crate::capture_render::build_capture_output_elements(
            state,
            output,
            renderer,
            blur_shaders,
            clear,
            false,
            None,
        );
        let _ = tracker.render_output(renderer, &mut framebuffer, 0, &elements, clear);
    }
    drop(framebuffer);
    let _ = backend.submit(Some(&[damage]));

    let elapsed = Duration::from_millis(u64::from(state.elapsed_ms()));
    let now: smithay::wayland::commit_timing::Timestamp = Clock::<Monotonic>::new().now().into();
    let mut barrier_released = false;
    for window in state.space.elements() {
        if let Some(surf) = window.wl_surface()
            && NeoDeskComp::release_surface_frame_barriers(&surf, now)
        {
            barrier_released = true;
        }
        window.send_frame(output, elapsed, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
    if state.send_background_frames(output, elapsed) | state.send_drag_picture_frame(output, elapsed) {
        barrier_released = true;
    }
    let layer_map = layer_map_for_output(output);
    for layer in layer_map.layers() {
        if NeoDeskComp::release_surface_frame_barriers(layer.wl_surface(), now) {
            barrier_released = true;
        }
        layer.send_frame(output, elapsed, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
    if let Some(lock_surface) = state.lock_surfaces.get(&output.name()) {
        if NeoDeskComp::release_surface_frame_barriers(lock_surface.wl_surface(), now) {
            barrier_released = true;
        }
        smithay::desktop::utils::send_frames_surface_tree(
            lock_surface.wl_surface(),
            output,
            elapsed,
            Some(Duration::ZERO),
            |_, _| Some(output.clone()),
        );
    }
    if barrier_released {
        state.needs_redraw = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_paths_isolates_headless_instances_by_pid() {
        let cfg = CompConfig::default();
        let (ctrl, ev) = socket_paths(&cfg, BackendKind::Headless).expect("headless socket paths");
        let pid = std::process::id().to_string();
        let ctrl_name = ctrl.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        let ev_name = ev.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        assert!(ctrl_name.contains(&pid) && ctrl_name != SOCKET_NAME, "unexpected headless control path: {ctrl_name}");
        assert!(ev_name.contains(&pid) && ev_name != EVENTS_SOCKET_NAME, "unexpected headless events path: {ev_name}");
    }
}
