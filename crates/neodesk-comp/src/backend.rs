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
use neodesk_core::shortcuts::Modifiers;
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event as InputEventTrait, InputEvent, KeyState,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent};
use smithay::desktop::space::render_output;
use smithay::input::keyboard::FilterResult;
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::output::{Mode as OutputMode, Output, Scale};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Rectangle, SERIAL_COUNTER, Transform};
use smithay::wayland::socket::ListeningSocketSource;

use crate::handlers::focus_window_under_pointer;
use crate::ipc;
use crate::state::{ClientState, NeoDeskComp};
use crate::{BackendKind, CompConfig};

/// Background backdrop color (deep rose-obsidian matching NeoDesk glass).
const BACKDROP_RGBA: [f32; 4] = [0.06, 0.04, 0.05, 1.0];
/// Solid black used when the session is locked without an active lock surface.
const LOCKED_BLACK_RGBA: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Resolve runtime socket paths cleanly from [`CompConfig`] and `$XDG_RUNTIME_DIR`.
fn socket_paths(config: &CompConfig) -> Result<(PathBuf, PathBuf), String> {
    if let (Some(c), Some(e)) = (&config.ipc_socket, &config.events_socket) {
        return Ok((c.clone(), e.clone()));
    }
    let dirs = paths::resolve().map_err(|err| format!("XDG path resolution failed: {err}"))?;
    let base = dirs.runtime_dir.unwrap_or_else(|| dirs.state_home.clone());
    let control = config.ipc_socket.clone().unwrap_or_else(|| base.join(SOCKET_NAME));
    let events = config.events_socket.clone().unwrap_or_else(|| base.join(EVENTS_SOCKET_NAME));
    Ok((control, events))
}

/// Remove the compositor's private IPC sockets on clean shutdown.
fn cleanup_sockets(control: &PathBuf, events: &PathBuf) {
    let _ = fs::remove_file(control);
    let _ = fs::remove_file(events);
}

/// Bind the Wayland listening socket and attach both it and `Display` to `event_loop`.
fn bind_wayland(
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
    match config.backend {
        BackendKind::Headless => run_headless(config),
        BackendKind::Nested => run_nested(config),
    }
}

/// Run `neodesk-comp` in pure headless mode (virtual output, full Wayland & IPC protocols, zero GPU required).
///
/// # Errors
/// Returns an error if sockets or the event loop cannot be initialised.
pub fn run_headless(config: &CompConfig) -> Result<(), String> {
    let mut event_loop: EventLoop<'static, NeoDeskComp> =
        EventLoop::try_new().map_err(|err| format!("calloop init failed: {err}"))?;
    let display: Display<NeoDeskComp> = Display::new().map_err(|err| format!("Wayland display init failed: {err}"))?;
    let display_handle = display.handle();

    let (wayland_socket_name, mut display) = bind_wayland(config, display, &event_loop)?;
    let (control_path, events_path) = socket_paths(config)?;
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

    // Wake calloop immediately whenever any Wayland client sends protocol messages (0.00% idle CPU).
    let display_fd = display
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .map_err(|err| format!("could not clone display poll fd: {err}"))?;
    event_loop
        .handle()
        .insert_source(Generic::new(display_fd, Interest::READ, Mode::Level), |_, _, state| {
            state.needs_redraw = true;
            Ok(PostAction::Continue)
        })
        .map_err(|err| format!("failed registering display fd: {err}"))?;

    if !config.startup_command.is_empty() {
        state.spawn_client(&config.startup_command);
    }

    while !state.should_quit {
        let _ = display.dispatch_clients(&mut state);
        let _ = display.flush_clients();
        state.space.refresh();
        state.popups.cleanup();
        state.prune_closed_windows();
        let _ = event_loop.dispatch(None, &mut state);
    }

    cleanup_sockets(&control_path, &events_path);
    Ok(())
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
    let (control_path, events_path) = socket_paths(config)?;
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
    let output = state.add_output(
        "NESTED-1",
        "NeoDesk Nested Window",
        initial_size.w,
        initial_size.h,
        config.refresh_mhz,
        config.scale,
    );
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    if !config.startup_command.is_empty() {
        state.spawn_client(&config.startup_command);
    }

    while !state.should_quit {
        let status = winit_loop.dispatch_new_events(|event| handle_winit_event(&mut state, &output, event));
        if matches!(status, smithay::reexports::winit::platform::pump_events::PumpStatus::Exit(_)) {
            state.should_quit = true;
            break;
        }

        let _ = display.dispatch_clients(&mut state);
        state.space.refresh();
        state.popups.cleanup();
        state.prune_closed_windows();

        if state.needs_redraw {
            render_nested_frame(&mut backend, &mut state, &output, &mut damage_tracker);
            state.needs_redraw = false;
        }

        let _ = display.flush_clients();
        let _ = event_loop.dispatch(Some(Duration::from_millis(16)), &mut state);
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
        WinitEvent::Input(input_event) => handle_input(state, output, input_event),
        WinitEvent::Focus(_) => {}
    }
}

fn handle_keyboard_input<E: KeyboardKeyEvent<winit::WinitInput>>(state: &mut NeoDeskComp, event: &E) {
    let serial = SERIAL_COUNTER.next_serial();
    let time = InputEventTrait::time_msec(event);
    let key_state = event.state();
    let keycode = event.key_code();
    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };
    keyboard.input::<(), _>(state, keycode, key_state, serial, time, |comp, mods, keysym| {
        let sym = keysym.modified_sym();
        let name = smithay::input::keyboard::xkb::keysym_get_name(sym);
        let mut m = Modifiers::NONE;
        if mods.logo {
            m |= Modifiers::SUPER;
        }
        if mods.ctrl {
            m |= Modifiers::CTRL;
        }
        if mods.alt {
            m |= Modifiers::ALT;
        }
        if mods.shift {
            m |= Modifiers::SHIFT;
        }
        let is_super_key = name.eq_ignore_ascii_case("Super_L") || name.eq_ignore_ascii_case("Super_R");
        if key_state == KeyState::Pressed {
            if is_super_key {
                comp.super_chord_dirty = false;
            } else if mods.logo {
                comp.super_chord_dirty = true;
            }
            if comp.try_shortcut(m, &name, false) {
                return FilterResult::Intercept(());
            }
        } else if is_super_key && !comp.super_chord_dirty {
            let tap_mods = m | Modifiers::SUPER;
            if comp.try_shortcut(tap_mods, &name, true) {
                return FilterResult::Intercept(());
            }
        }
        FilterResult::Forward
    });
}

fn handle_input(state: &mut NeoDeskComp, output: &Output, event: InputEvent<winit::WinitInput>) {
    match event {
        InputEvent::Keyboard { event } => handle_keyboard_input(state, &event),
        InputEvent::PointerMotionAbsolute { event } => {
            let output_geo = state
                .space
                .output_geometry(output)
                .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
            let pos = event.position_transformed(output_geo.size);
            state.pointer_location = pos;
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time_msec(&event);
            let under = if state.is_locked() {
                state.lock_surfaces.get(&output.name()).map(|ls| (ls.wl_surface().clone(), (0.0, 0.0).into()))
            } else {
                state
                    .space
                    .element_under(pos)
                    .and_then(|(w, loc)| w.toplevel().map(|t| (t.wl_surface().clone(), loc.to_f64())))
            };
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.motion(state, under, &MotionEvent { location: pos, serial, time });
                pointer.frame(state);
            }
        }
        InputEvent::PointerButton { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time_msec(&event);
            let button = event.button_code();
            let bstate = event.state();
            if bstate == ButtonState::Pressed {
                focus_window_under_pointer(state);
            }
            if let Some(pointer) = state.seat.get_pointer() {
                pointer.button(state, &ButtonEvent { button, state: bstate, serial, time });
                pointer.frame(state);
            }
        }
        InputEvent::PointerAxis { event } => {
            let source = event.source();
            let h = event
                .amount(Axis::Horizontal)
                .unwrap_or_else(|| event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.0);
            let v = event
                .amount(Axis::Vertical)
                .unwrap_or_else(|| event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.0);
            let mut frame = AxisFrame::new(InputEventTrait::time_msec(&event)).source(source);
            if h != 0.0 {
                frame = frame.value(Axis::Horizontal, h);
            }
            if v != 0.0 {
                frame = frame.value(Axis::Vertical, v);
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
        _ => {}
    }
}

fn render_nested_frame(
    backend: &mut winit::WinitGraphicsBackend<GlesRenderer>,
    state: &mut NeoDeskComp,
    output: &Output,
    damage_tracker: &mut OutputDamageTracker,
) {
    let size = backend.window_size();
    let damage = Rectangle::from_size(size);
    let Ok((renderer, mut framebuffer)) = backend.bind() else {
        return;
    };
    if state.is_locked() {
        // Atomic lock screen guarantee: NEVER render normal desktop windows while locked.
        let empty: [&smithay::desktop::Space<smithay::desktop::Window>; 0] = [];
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = state
            .lock_surfaces
            .get(&output.name())
            .map(|ls| {
                smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                    renderer,
                    ls.wl_surface(),
                    (0, 0),
                    output.current_scale().fractional_scale(),
                    1.0,
                    smithay::backend::renderer::element::Kind::Unspecified,
                )
            })
            .unwrap_or_default();
        let _ = render_output(
            output,
            renderer,
            &mut framebuffer,
            1.0,
            0,
            empty,
            &elements,
            damage_tracker,
            Color32F::from(LOCKED_BLACK_RGBA),
        );
    } else {
        let custom: [WaylandSurfaceRenderElement<GlesRenderer>; 0] = [];
        let _ = render_output(
            output,
            renderer,
            &mut framebuffer,
            1.0,
            0,
            [&state.space],
            &custom,
            damage_tracker,
            Color32F::from(BACKDROP_RGBA),
        );
    }
    drop(framebuffer);
    let _ = backend.submit(Some(&[damage]));

    let elapsed = Duration::from_millis(u64::from(state.elapsed_ms()));
    for window in state.space.elements() {
        window.send_frame(output, elapsed, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }
}
