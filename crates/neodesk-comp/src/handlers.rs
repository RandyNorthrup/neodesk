// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Smithay Wayland protocol handler implementations for [`NeoDeskComp`].

use std::borrow::Cow;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use neodesk_core::compositor::neodesk::Event;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::drm::DrmNode;
use smithay::backend::input::KeyState;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{
    LayerSurface as DesktopLayerSurface, PopupKind, Window, WindowSurfaceType, layer_map_for_output,
};
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState};
use smithay::input::pointer::PointerHandle;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER, Serial};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, SubsurfaceCachedState,
    SurfaceAttributes, add_blocker, add_pre_commit_hook, get_children, get_parent, is_sync_subsurface, with_states,
};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::drm_lease::{
    DrmLease, DrmLeaseBuilder, DrmLeaseHandler, DrmLeaseRequest, DrmLeaseState, LeaseRejected,
};
use smithay::wayland::drm_syncobj::{DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelListHandler, ForeignToplevelListState};
use smithay::wayland::fractional_scale::FractionalScaleHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::input_method::{InputMethodHandler, PopupSurface as InputMethodPopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::{PointerConstraintsHandler, with_pointer_constraint};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::security_context::{SecurityContext, SecurityContextHandler, SecurityContextListenerSource};
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler, set_data_device_focus,
};
use smithay::wayland::selection::ext_data_control::{
    DataControlHandler as ExtDataControlHandler, DataControlState as ExtDataControlState,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::wlr_data_control::{
    DataControlHandler as WlrDataControlHandler, DataControlState as WlrDataControlState,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker};
use smithay::wayland::shell::wlr_layer::{
    KeyboardInteractivity, Layer, LayerSurface, LayerSurfaceData, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::dialog::XdgDialogHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::text_input::TextInputSeat;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::wayland::xdg_foreign::{XdgForeignHandler, XdgForeignState};
use smithay::wayland::xdg_system_bell::XdgSystemBellHandler;
use smithay::wayland::xdg_toplevel_tag::XdgToplevelTagHandler;
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabHandler;
use smithay::{
    delegate_alpha_modifier, delegate_commit_timing, delegate_compositor, delegate_content_type, delegate_cursor_shape,
    delegate_data_control, delegate_data_device, delegate_dmabuf, delegate_drm_lease, delegate_drm_syncobj,
    delegate_ext_data_control, delegate_fifo, delegate_foreign_toplevel_list, delegate_fractional_scale,
    delegate_idle_notify, delegate_input_method_manager, delegate_keyboard_shortcuts_inhibit, delegate_layer_shell,
    delegate_output, delegate_pointer_constraints, delegate_pointer_gestures, delegate_presentation,
    delegate_primary_selection, delegate_relative_pointer, delegate_seat, delegate_security_context,
    delegate_session_lock, delegate_shm, delegate_single_pixel_buffer, delegate_tablet_manager,
    delegate_text_input_manager, delegate_viewporter, delegate_virtual_keyboard_manager, delegate_xdg_activation,
    delegate_xdg_decoration, delegate_xdg_dialog, delegate_xdg_foreign, delegate_xdg_shell, delegate_xdg_system_bell,
    delegate_xdg_toplevel_tag, delegate_xwayland_keyboard_grab, delegate_xwayland_shell,
};

use crate::state::{ClientState, GrabMode, NeoDeskComp, SessionLockState};

impl BufferHandler for NeoDeskComp {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for NeoDeskComp {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

/// Apply pending `wl_subsurface.set_position` locations for all direct desync children of
/// `parent` (and recursively through any sync children whose state committed with `parent`).
///
/// Per the Wayland `wl_subsurface.set_position` specification, scheduled coordinates take effect
/// when the parent surface's state is applied — regardless of whether the child is sync or
/// desync. Smithay 0.7 only commits child `CachedState` for sync children during parent commit,
/// leaving desync subsurfaces (Vulkan/DXVK/video overlays) frozen at stale positions until the
/// child itself commits a new frame.
fn apply_pending_desync_subsurface_positions(parent: &WlSurface) -> bool {
    let mut moved = false;
    for child in get_children(parent) {
        if is_sync_subsurface(&child) {
            moved |= apply_pending_desync_subsurface_positions(&child);
        } else {
            with_states(&child, |states| {
                let mut guard = states.cached_state.get::<SubsurfaceCachedState>();
                let pending_loc = guard.pending().location;
                let current = guard.current();
                if current.location != pending_loc {
                    current.location = pending_loc;
                    moved = true;
                }
            });
        }
    }
    moved
}

/// Tracks whether a `wlr-layer-shell` surface has already presented an initial buffer.
struct LayerSurfaceMapped(std::sync::atomic::AtomicBool);

impl CompositorHandler for NeoDeskComp {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _dh, surface| {
            let maybe_blocker = with_states(surface, |states| {
                let has_new_buffer = matches!(
                    states.cached_state.get::<SurfaceAttributes>().pending().buffer,
                    Some(BufferAssignment::NewBuffer(_))
                );
                if !has_new_buffer {
                    return None;
                }
                let mut guard = states.cached_state.get::<DrmSyncobjCachedState>();
                let pending = guard.pending();
                pending.release_point.as_ref()?;
                pending.acquire_point.as_ref().and_then(|pt| pt.generate_blocker().ok())
            });
            if let Some((blocker, source)) = maybe_blocker {
                let surf = surface.clone();
                if state
                    .loop_handle
                    .insert_source(source, move |(), &mut (), comp| {
                        let dh = comp.display_handle.clone();
                        if let Some(client) = surf.client() {
                            if let Some(data) = client.get_data::<ClientState>() {
                                data.compositor_state.blocker_cleared(comp, &dh);
                            } else if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
                                data.compositor_state.blocker_cleared(comp, &dh);
                            }
                        }
                        Ok(())
                    })
                    .is_ok()
                {
                    add_blocker(surface, blocker);
                }
            }
        });
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(data) = client.get_data::<ClientState>() {
            return &data.compositor_state;
        }
        if let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        unreachable!("every connected client carries ClientState or XWaylandClientData")
    }

    #[allow(clippy::too_many_lines)] // full Wayland surface commit path across toplevels, popups, and layers
    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        crate::blur::commit(surface);
        if is_sync_subsurface(surface) {
            return;
        }
        if apply_pending_desync_subsurface_positions(surface) {
            self.needs_redraw = true;
        }
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }

        // Send initial configure on first commit for XDG toplevels.
        if let Some(window) = self
            .windows
            .iter()
            .find(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == root.id()))
            .map(|m| m.window.clone())
        {
            window.on_commit();
            self.apply_pending_tile_location(&root);
            self.note_window_buffer_commit(&root);
            let initial_done = with_states(&root, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|d| d.lock().ok())
                    .is_some_and(|d| d.initial_configure_sent)
            });
            if !initial_done && let Some(toplevel) = window.toplevel() {
                // Re-tile now that the client has committed its initial min_size / max_size hints
                // before sending the spec-compliant initial xdg_surface.configure.
                self.relayout_workspace();
                toplevel.send_configure();
            }
            self.sync_wayland_surface_mapping(&root);
            self.refresh_window_metadata(&root);
        } else {
            self.note_window_buffer_commit(&root);
        }

        // Send initial configure for XDG popups.
        self.popups.commit(&root);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(&root) {
            let initial_done = with_states(&root, |states| {
                states
                    .data_map
                    .get::<smithay::wayland::shell::xdg::XdgPopupSurfaceData>()
                    .and_then(|d| d.lock().ok())
                    .is_some_and(|d| d.initial_configure_sent)
            });
            if !initial_done {
                let _ = popup.send_configure();
            }
        }

        // Arrange layer surfaces, send initial wlr-layer-shell configure, and recompute usable work area.
        let mut layers_changed = false;
        let mut touched_layer = false;
        let mut release_layer_focus = false;
        let mut newly_mapped_on_demand: Option<WlSurface> = None;
        let focused_id = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|target| target.wl_surface().map(|s| s.id()));
        for output in &self.outputs {
            let mut map = layer_map_for_output(output);
            if let Some(layer) = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL).cloned() {
                touched_layer = true;
                let prev_zone = map.non_exclusive_zone();
                map.arrange();
                let next_zone = map.non_exclusive_zone();
                let initial_done = with_states(&root, |states| {
                    states
                        .data_map
                        .get::<LayerSurfaceData>()
                        .and_then(|d| d.lock().ok())
                        .is_some_and(|d| d.initial_configure_sent)
                });
                if !initial_done {
                    layer.layer_surface().send_configure();
                }
                output.enter(&root);
                let scale = output.current_scale().fractional_scale();
                with_states(&root, |states| {
                    smithay::wayland::fractional_scale::with_fractional_scale(states, |fs| {
                        fs.set_preferred_scale(scale);
                    });
                });
                // Only re-tile workspace windows when a layer surface actually changed the usable work area
                // (prevents bar clock ticks, hover tooltips, dock bursts, and menubar slide frames from spamming
                // redundant xdg_toplevel configures and causing visible window jitter).
                if next_zone != prev_zone {
                    layers_changed = true;
                }
                let interactivity = layer.cached_state().keyboard_interactivity;
                let has_buffer =
                    smithay::backend::renderer::utils::with_renderer_surface_state(&root, |s| s.buffer().is_some())
                        .unwrap_or(false);
                let was_mapped = with_states(&root, |states| {
                    let inserted = states
                        .data_map
                        .insert_if_missing_threadsafe(|| LayerSurfaceMapped(std::sync::atomic::AtomicBool::new(false)));
                    if inserted {
                        false
                    } else {
                        states
                            .data_map
                            .get::<LayerSurfaceMapped>()
                            .is_some_and(|b| b.0.load(std::sync::atomic::Ordering::Relaxed))
                    }
                });
                with_states(&root, |states| {
                    if let Some(flag) = states.data_map.get::<LayerSurfaceMapped>() {
                        flag.0.store(has_buffer, std::sync::atomic::Ordering::Relaxed);
                    }
                });
                if !was_mapped
                    && has_buffer
                    && layer.layer() == Layer::Overlay
                    && interactivity == KeyboardInteractivity::OnDemand
                {
                    newly_mapped_on_demand = Some(root.clone());
                }
                if (interactivity == KeyboardInteractivity::None || !has_buffer)
                    && focused_id.as_ref().is_some_and(|id| *id == root.id())
                {
                    release_layer_focus = true;
                }
            }
        }
        if layers_changed {
            self.relayout_workspace();
        }
        if !self.is_locked() && touched_layer {
            // Always focus the single highest-priority mapped Exclusive layer (e.g. `neodesk-polkit`
            // above `neodesk-settings`), so repaints on an underlying overlay can never steal keyboard focus.
            if let Some(layer_surface) = crate::backend::topmost_exclusive_layer(self) {
                let already_focused = focused_id.as_ref().is_some_and(|id| *id == layer_surface.id());
                if !already_focused && let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.set_focus(
                        self,
                        Some(KeyboardFocusTarget::Wayland(layer_surface)),
                        SERIAL_COUNTER.next_serial(),
                    );
                }
            } else if let Some(layer_surface) = newly_mapped_on_demand {
                // Give newly opened OnDemand Overlay popups (such as Notifications and bar flyouts opened via
                // mouse click) immediate keyboard focus so Escape closes them without needing a click inside.
                if let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.set_focus(
                        self,
                        Some(KeyboardFocusTarget::Wayland(layer_surface)),
                        SERIAL_COUNTER.next_serial(),
                    );
                }
            } else if release_layer_focus {
                self.focus_top_on_active_workspace();
            }
        }

        self.needs_redraw = true;
    }

    fn destroyed(&mut self, _surface: &WlSurface) {
        self.popups.cleanup();
        self.needs_redraw = true;
    }
}

impl XdgShellHandler for NeoDeskComp {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let is_sandboxed = self
            .display_handle
            .get_client(surface.wl_surface().id())
            .is_ok_and(|c| c.get_data::<ClientState>().is_some_and(ClientState::is_sandboxed));
        if !is_sandboxed {
            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Activated);
            });
        }
        let window = Window::new_wayland_window(surface);
        self.register_window(window);
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        if surface.get_parent_surface().is_some() {
            self.constrain_popup(&surface, positioner);
            let _ = self.popups.track_popup(PopupKind::Xdg(surface));
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        self.constrain_popup(&surface, positioner);
        surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.remove_window_by_toplevel(&surface);
        self.prune_closed_windows();
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.popups.cleanup();
        self.needs_redraw = true;
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        let win =
            self.windows.iter().find(|m| m.window.toplevel().is_some_and(|t| t == &surface)).map(|m| m.window.clone());
        if let Some(window) = win {
            self.sync_child_parent_relationship(&window);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        // NeoDesk is a tiling compositor: keep the window strictly inside its gapped tiled cell
        // (`TILED_*`, never `Maximized` with an un-gapped work-area size that overflows screen
        // edges or causes Wine/Win32 apps to enter `WS_MAXIMIZE` border-overhang mode). Always
        // reply with a configure event once initial configure has completed per xdg-shell spec.
        surface.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Maximized);
        });
        self.relayout_workspace();
        let initial_done = with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok())
                .is_some_and(|d| d.initial_configure_sent)
        });
        if initial_done {
            surface.send_configure();
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Maximized);
        });
        self.relayout_workspace();
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        if let Some(m) = self.windows.iter_mut().find(|w| w.window.toplevel().is_some_and(|t| t == &surface)) {
            m.fullscreen = true;
        }
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Fullscreen);
        });
        self.relayout_workspace();
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(m) = self.windows.iter_mut().find(|w| w.window.toplevel().is_some_and(|t| t == &surface)) {
            m.fullscreen = false;
        }
        surface.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Fullscreen);
        });
        self.relayout_workspace();
    }

    fn minimize_request(&mut self, _surface: ToplevelSurface) {
        // NeoDesk uses workspace parking rather than client-initiated minimization. Ignoring
        // xdg_toplevel.set_minimized (standard on tiling Wayland compositors per xdg-shell)
        // prevents accidental disappearance and stops Win32/.NET apps that create their main
        // window minimized behind a splash screen from getting trapped in `special:minimized`.
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        if self.is_locked() {
            return;
        }
        let valid_grab = self.seat.get_pointer().is_some_and(|pointer| {
            pointer.has_grab(serial)
                && pointer.current_focus().as_ref().is_some_and(|focused| {
                    let mut root = focused.clone();
                    while let Some(parent) = get_parent(&root) {
                        root = parent;
                    }
                    root.id() == surface.wl_surface().id()
                })
        });
        if !valid_grab {
            return;
        }
        let addr =
            self.windows.iter().find(|w| w.window.toplevel().is_some_and(|t| t == &surface)).map(|w| w.address.clone());
        if let Some(address) = addr {
            self.begin_window_grab(&address, GrabMode::Move, None);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if self.is_locked() {
            return;
        }
        let valid_grab = self.seat.get_pointer().is_some_and(|pointer| {
            pointer.has_grab(serial)
                && pointer.current_focus().as_ref().is_some_and(|focused| {
                    let mut root = focused.clone();
                    while let Some(parent) = get_parent(&root) {
                        root = parent;
                    }
                    root.id() == surface.wl_surface().id()
                })
        });
        if !valid_grab {
            return;
        }
        let addr =
            self.windows.iter().find(|w| w.window.toplevel().is_some_and(|t| t == &surface)).map(|w| w.address.clone());
        if let Some(address) = addr {
            let mode = match edges {
                xdg_toplevel::ResizeEdge::Top => {
                    GrabMode::Resize { top: true, bottom: false, left: false, right: false }
                }
                xdg_toplevel::ResizeEdge::Bottom => {
                    GrabMode::Resize { top: false, bottom: true, left: false, right: false }
                }
                xdg_toplevel::ResizeEdge::Left => {
                    GrabMode::Resize { top: false, bottom: false, left: true, right: false }
                }
                xdg_toplevel::ResizeEdge::Right => {
                    GrabMode::Resize { top: false, bottom: false, left: false, right: true }
                }
                xdg_toplevel::ResizeEdge::TopLeft => {
                    GrabMode::Resize { top: true, bottom: false, left: true, right: false }
                }
                xdg_toplevel::ResizeEdge::TopRight => {
                    GrabMode::Resize { top: true, bottom: false, left: false, right: true }
                }
                xdg_toplevel::ResizeEdge::BottomLeft => {
                    GrabMode::Resize { top: false, bottom: true, left: true, right: false }
                }
                xdg_toplevel::ResizeEdge::BottomRight | _ => {
                    GrabMode::Resize { top: false, bottom: true, left: false, right: true }
                }
            };
            self.begin_window_grab(&address, mode, None);
        }
    }
}

impl XdgDecorationHandler for NeoDeskComp {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
        });
        toplevel.send_pending_configure();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: zxdg_toplevel_decoration_v1::Mode) {
        // NeoDesk draws rounded window borders/glows on the GPU without server-side titlebars, so
        // always negotiate ClientSide decorations so apps keep their own titlebars and close buttons.
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
        });
        toplevel.send_pending_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(zxdg_toplevel_decoration_v1::Mode::ClientSide);
        });
        toplevel.send_pending_configure();
    }
}

impl WlrLayerShellHandler for NeoDeskComp {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(&mut self, surface: LayerSurface, output: Option<WlOutput>, _layer: Layer, namespace: String) {
        // Only outputs the compositor actually drives may host a layer surface: a `wl_output` left over from a
        // connector that failed to light (or already unplugged) would strand the surface where nothing renders it.
        let requested = output.as_ref().and_then(smithay::output::Output::from_resource);
        let target_output = requested
            .filter(|candidate| self.outputs.contains(candidate))
            .or_else(|| self.focused_output())
            .or_else(|| self.outputs.first().cloned());
        let Some(target) = target_output else {
            surface.send_close();
            return;
        };
        let layer_surface = DesktopLayerSurface::new(surface, namespace);
        let wl_surface = layer_surface.wl_surface().clone();
        target.enter(&wl_surface);
        let scale = target.current_scale().fractional_scale();
        with_states(&wl_surface, |states| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |fs| {
                fs.set_preferred_scale(scale);
            });
        });
        let mut map = layer_map_for_output(&target);
        let _ = map.map_layer(&layer_surface);
        map.arrange();
        drop(map);
        self.relayout_workspace();
        self.needs_redraw = true;
    }

    fn new_popup(&mut self, _parent: LayerSurface, popup: PopupSurface) {
        let positioner = popup.with_pending_state(|state| state.positioner);
        self.constrain_popup(&popup, positioner);
        let _ = self.popups.track_popup(PopupKind::Xdg(popup));
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        let destroyed_id = surface.wl_surface().id();
        for output in &self.outputs {
            let mut map = layer_map_for_output(output);
            let found = map.layers().find(|l| l.layer_surface().wl_surface().id() == destroyed_id).cloned();
            if let Some(layer) = found {
                map.unmap_layer(&layer);
                map.arrange();
            }
        }
        let had_focus = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .is_some_and(|focused| focused.wl_surface().is_some_and(|s| s.id() == destroyed_id));
        if had_focus && !self.is_locked() {
            if let Some(next_layer) = crate::backend::topmost_exclusive_layer(self)
                && let Some(keyboard) = self.seat.get_keyboard()
            {
                keyboard.set_focus(self, Some(KeyboardFocusTarget::Wayland(next_layer)), SERIAL_COUNTER.next_serial());
            } else {
                self.focus_top_on_active_workspace();
            }
        }
        self.relayout_workspace();
        self.needs_redraw = true;
    }
}

impl SessionLockHandler for NeoDeskComp {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        self.lock_status = SessionLockState::Locked;
        self.a11y_keys.reset();
        self.clear_client_focus();
        confirmation.lock();
        self.emit_event(&Event::LockChanged { locked: true });
        self.needs_redraw = true;
    }

    fn unlock(&mut self) {
        self.lock_status = SessionLockState::Unlocked;
        self.lock_surfaces.clear();
        self.focus_top_on_active_workspace();
        self.emit_event(&Event::LockChanged { locked: false });
        self.needs_redraw = true;
    }

    fn new_surface(&mut self, surface: LockSurface, wl_output: WlOutput) {
        let requested = smithay::output::Output::from_resource(&wl_output);
        let output =
            requested.filter(|candidate| self.outputs.contains(candidate)).or_else(|| self.outputs.first().cloned());
        if let Some(output) = output {
            let geo: Rectangle<i32, Logical> = self
                .space
                .output_geometry(&output)
                .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
            let out_name = output.name();
            let wl_surf = surface.wl_surface().clone();
            // Deliver the host output's exact wl_output enter and fractional scale before configure so GTK 4
            // renders each monitor's lock surface at that monitor's native HiDPI scale (not the last focused monitor's).
            output.enter(&wl_surf);
            crate::state::set_tree_fractional_scale(&wl_surf, output.current_scale().fractional_scale());
            surface.with_pending_state(|state| {
                state.size = Some(
                    (u32::try_from(geo.size.w.max(1)).unwrap_or(1280), u32::try_from(geo.size.h.max(1)).unwrap_or(800))
                        .into(),
                );
            });
            surface.send_configure();
            self.lock_surfaces.insert(out_name.clone(), surface);
            // Primary display's lock surface always wins keyboard focus; a secondary surface only takes focus if
            // nothing is focused yet (so a hotplugged or later-created secondary never steals focus from primary).
            let is_primary = self.primary_output_name().as_deref() == Some(out_name.as_str());
            let has_focus = self.seat.get_keyboard().and_then(|kb| kb.current_focus()).is_some();
            if is_primary || !has_focus {
                self.focus_lock_surface(&wl_surf);
            }
            self.needs_redraw = true;
        }
    }
}

/// Seat keyboard focus target supporting both native Wayland surfaces and `XWayland` X11 windows.
///
/// Using [`smithay::xwayland::X11Surface`] directly as a [`KeyboardTarget`] ensures Smithay issues
/// X11 `XSetInputFocus` and `WM_TAKE_FOCUS` whenever an X11 window receives keyboard focus, in
/// addition to standard Wayland `wl_keyboard` events.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyboardFocusTarget {
    /// Native Wayland toplevel, `wlr-layer-shell` overlay, or session-lock surface.
    Wayland(WlSurface),
    /// Rootless `XWayland` X11 window.
    X11(smithay::xwayland::X11Surface),
}

impl From<WlSurface> for KeyboardFocusTarget {
    fn from(surface: WlSurface) -> Self {
        Self::Wayland(surface)
    }
}

impl From<smithay::xwayland::X11Surface> for KeyboardFocusTarget {
    fn from(surface: smithay::xwayland::X11Surface) -> Self {
        Self::X11(surface)
    }
}

impl IsAlive for KeyboardFocusTarget {
    fn alive(&self) -> bool {
        match self {
            Self::Wayland(surface) => surface.alive(),
            Self::X11(surface) => surface.alive(),
        }
    }
}

impl WaylandFocus for KeyboardFocusTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Self::Wayland(surface) => Some(Cow::Borrowed(surface)),
            Self::X11(surface) => surface.wl_surface().map(Cow::Owned),
        }
    }
}

impl KeyboardTarget<NeoDeskComp> for KeyboardFocusTarget {
    fn enter(&self, seat: &Seat<NeoDeskComp>, data: &mut NeoDeskComp, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::enter(surface, seat, data, keys, serial),
            Self::X11(surface) => KeyboardTarget::enter(surface, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<NeoDeskComp>, data: &mut NeoDeskComp, serial: Serial) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::leave(surface, seat, data, serial),
            Self::X11(surface) => KeyboardTarget::leave(surface, seat, data, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<NeoDeskComp>,
        data: &mut NeoDeskComp,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::key(surface, seat, data, key, state, serial, time),
            Self::X11(surface) => KeyboardTarget::key(surface, seat, data, key, state, serial, time),
        }
    }

    fn modifiers(&self, seat: &Seat<NeoDeskComp>, data: &mut NeoDeskComp, modifiers: ModifiersState, serial: Serial) {
        data.set_shift_held(modifiers.shift);
        match self {
            Self::Wayland(surface) => KeyboardTarget::modifiers(surface, seat, data, modifiers, serial),
            Self::X11(surface) => KeyboardTarget::modifiers(surface, seat, data, modifiers, serial),
        }
    }
}

impl SeatHandler for NeoDeskComp {
    type KeyboardFocus = KeyboardFocusTarget;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&KeyboardFocusTarget>) {
        let focused_wl = focused.and_then(|target| target.wl_surface().map(Cow::into_owned));
        // Deliver Wayland clipboard (`wl_data_device`) and primary selection (`zwp_primary_selection`)
        // focus to the active client on every focus change so copy/paste works reliably across all
        // native Wayland, GTK 4, Chrome/Electron, Wine, and XWayland apps (never while locked).
        let focus_client = if self.is_locked() {
            None
        } else {
            focused_wl.as_ref().and_then(|s| self.display_handle.get_client(s.id()).ok())
        };
        set_data_device_focus(&self.display_handle, seat, focus_client.clone());
        set_primary_focus(&self.display_handle, seat, focus_client);

        let ti = seat.text_input();
        ti.leave();
        ti.set_focus(focused_wl.clone());
        if focused_wl.is_some() {
            ti.enter();
        }
        self.sync_touch_osk();
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: smithay::input::pointer::CursorImageStatus) {
        self.cursor_status = image;
        self.sync_cursor_surface_output();
        self.needs_redraw = true;
    }
}

impl SelectionHandler for NeoDeskComp {
    type SelectionUserData = ();

    fn new_selection(&mut self, ty: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        if let Some(xwm) = self.xwm.as_mut() {
            let mimes = source.map(|src| src.mime_types());
            let _ = xwm.new_selection(ty, mimes);
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &(),
    ) {
        if let Some(xwm) = self.xwm.as_mut() {
            let _ = xwm.send_selection(ty, mime_type, fd, self.loop_handle.clone());
        }
    }
}

impl ClientDndGrabHandler for NeoDeskComp {}
impl ServerDndGrabHandler for NeoDeskComp {}

impl DataDeviceHandler for NeoDeskComp {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl PrimarySelectionHandler for NeoDeskComp {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl ExtDataControlHandler for NeoDeskComp {
    fn data_control_state(&self) -> &ExtDataControlState {
        &self.ext_data_control_state
    }
}

impl WlrDataControlHandler for NeoDeskComp {
    fn data_control_state(&self) -> &WlrDataControlState {
        &self.wlr_data_control_state
    }
}

impl IdleNotifierHandler for NeoDeskComp {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl PointerConstraintsHandler for NeoDeskComp {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if pointer.current_focus().as_ref().is_some_and(|focused| focused.id() == surface.id()) {
            with_pointer_constraint(surface, pointer, |constraint| {
                if let Some(constraint) = constraint {
                    constraint.activate();
                }
            });
        }
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let origin = self
            .windows
            .iter()
            .find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root.id()))
            .and_then(|m| self.space.element_location(&m.window))
            .map_or_else(|| Point::from((0.0, 0.0)), Point::to_f64);
        with_pointer_constraint(surface, pointer, |constraint| {
            if let Some(constraint) = constraint
                && constraint.is_active()
            {
                self.pointer_location = origin + location;
            }
        });
    }
}

impl XdgDialogHandler for NeoDeskComp {
    fn modal_changed(&mut self, toplevel: ToplevelSurface, is_modal: bool) {
        if let Some(managed) = self
            .windows
            .iter_mut()
            .find(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == toplevel.wl_surface().id()))
            && managed.modal_dialog != is_modal
        {
            managed.modal_dialog = is_modal;
            self.relayout_workspace();
        }
    }
}

/// Provenance recorded at `xdg_activation_v1` token-creation time (`#182`).
struct ActivationTokenProvenance {
    from_sandbox: bool,
    key_epoch: u64,
}

impl XdgActivationHandler for NeoDeskComp {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let from_sandbox = data.client_id.as_ref().is_none_or(|cid| {
            self.display_handle
                .backend_handle()
                .get_client_data(cid.clone())
                .ok()
                .is_none_or(|cd| cd.downcast_ref::<ClientState>().is_some_and(ClientState::is_sandboxed))
        });
        data.user_data.insert_if_missing_threadsafe(|| ActivationTokenProvenance {
            from_sandbox,
            key_epoch: self.user_key_epoch,
        });
        true
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if self.is_locked() {
            return;
        }
        let Some(idx) =
            self.windows.iter().position(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == surface.id()))
        else {
            return;
        };
        let address = self.windows[idx].address.clone();
        let target_ws = self.windows[idx].workspace.clone();
        let is_minimised = self.windows[idx].minimised;

        if self.windows[idx].is_sandboxed() {
            // Single-use token: always consume so a sandboxed client can never replay an activation grant.
            self.xdg_activation_state.remove_token(&token);
            let prov = token_data.user_data.get::<ActivationTokenProvenance>();
            let from_host = prov.is_some_and(|p| !p.from_sandbox);
            if from_host {
                let Some(p) = prov else {
                    return;
                };
                if token_data.timestamp.elapsed() > Duration::from_secs(15) {
                    return;
                }
                if let Some(ref tok_app_id) = token_data.app_id
                    && self.windows[idx].sandbox_app_id.as_deref() != Some(tok_app_id.as_str())
                {
                    return;
                }
                let same_sandbox_focused = self.windows[idx]
                    .sandbox_app_id
                    .as_deref()
                    .is_some_and(|id| self.focused_sandbox_app_id().as_deref() == Some(id));
                if p.key_epoch != self.user_key_epoch && !same_sandbox_focused {
                    return;
                }
                if !is_minimised && target_ws != self.active_workspace {
                    self.mark_workspace_urgent(&target_ws);
                    return;
                }
                if self.windows[idx].is_visibly_focusable()
                    || (is_minimised && self.windows[idx].has_visible_sandbox_surface())
                {
                    self.focus_window_by_address(&address);
                } else if self.windows[idx].mapping == crate::state::SurfaceMappingState::PendingInitialBuffer {
                    self.windows[idx].pending_host_activation = Some((Instant::now(), p.key_epoch));
                }
            } else {
                // Sandboxed clients cannot self-activate from the background: require visible mapping,
                // a fresh seat input serial, and that the requesting surface already holds keyboard focus.
                if !self.windows[idx].is_visibly_focusable() {
                    return;
                }
                if !is_minimised && target_ws != self.active_workspace {
                    self.mark_workspace_urgent(&target_ws);
                    return;
                }
                if token_data.serial.is_none() || token_data.timestamp.elapsed() > Duration::from_secs(10) {
                    return;
                }
                let req_has_focus = token_data.surface.as_ref().is_some_and(|s| self.has_keyboard_focus(s));
                if !req_has_focus {
                    return;
                }
                self.focus_window_by_address(&address);
            }
            return;
        }

        // Cross-workspace activation (e.g. an app on WS 2 opens a login link into Chrome on WS 1):
        // NEVER yank Chrome onto WS 2 or hijack the active workspace — keep Chrome on WS 1 and flash
        // WS 1's workspace indicator in the active theme colour so the user sees it needs attention.
        if !is_minimised && target_ws != self.active_workspace {
            self.mark_workspace_urgent(&target_ws);
            return;
        }
        // Same-workspace activation requires a fresh user-initiated seat input serial (<= 10 s old).
        if token_data.serial.is_none() || token_data.timestamp.elapsed() > Duration::from_secs(10) {
            return;
        }
        if let Some(ref req_surface) = token_data.surface
            && let Some(req_win) = self
                .windows
                .iter()
                .find(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == req_surface.id()))
            && req_win.workspace != self.active_workspace
        {
            return;
        }
        self.focus_window_by_address(&address);
    }
}

impl DmabufHandler for NeoDeskComp {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, _dmabuf: Dmabuf, notifier: ImportNotifier) {
        let _ = notifier.successful::<Self>();
    }
}

impl DrmSyncobjHandler for NeoDeskComp {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.drm_syncobj_state.as_mut()
    }
}

impl ForeignToplevelListHandler for NeoDeskComp {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_list_state
    }
}

impl OutputHandler for NeoDeskComp {}

impl FractionalScaleHandler for NeoDeskComp {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.scale_for_surface(&surface);
        with_states(&surface, |states| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |fs| {
                fs.set_preferred_scale(scale);
            });
        });
    }
}

/// Focus what a click or a first finger at `pos` lands on: the monitor there takes focus, then the surface under it.
pub fn focus_at(state: &mut NeoDeskComp, pos: Point<f64, Logical>) {
    if state.is_locked() {
        if let Some(output) = state.output_at(pos)
            && let Some(surface) = state.lock_surfaces.get(&output.name()).map(|ls| ls.wl_surface().clone())
        {
            state.focus_lock_surface(&surface);
        }
        return;
    }
    if let Some(output) = state.output_at(pos) {
        state.focus_output(&output.name());
    }
    // Check interactive Overlay/Top layer surfaces first (open dock, launcher, settings, popups).
    for target_layer in [Layer::Overlay, Layer::Top] {
        if let Some((surface, interactivity)) = crate::backend::layer_focus_under(state, pos, target_layer) {
            if interactivity != KeyboardInteractivity::None
                && let Some(keyboard) = state.seat.get_keyboard()
            {
                keyboard.set_focus(state, Some(KeyboardFocusTarget::Wayland(surface)), SERIAL_COUNTER.next_serial());
            }
            return;
        }
    }
    // Clicking inside an open window popup (dropdown, combobox, menu) keeps focus on its parent window
    // rather than stealing or clearing keyboard focus and dismissing the popup mid-click.
    if let Some((_, _, maybe_addr)) = crate::backend::window_popup_under_on_output(state, pos) {
        if let Some(addr) = maybe_addr
            && state.focused_window_address().as_deref() != Some(addr.as_str())
        {
            state.focus_window_by_address(&addr);
        }
        return;
    }
    let hit = state.window_under_on_output(pos).map(|(w, _)| w);
    if let Some(window) = hit {
        if let Some(addr) = state.windows.iter().find(|m| m.window == window).map(|m| m.address.clone()) {
            state.focus_window_by_address(&addr);
        }
        // Unmanaged override-redirect X11 popups/dropdowns live in `space` but not `windows`:
        // preserve the parent X11 window's focus so the click activates the menu item.
    } else if let Some(keyboard) = state.seat.get_keyboard() {
        keyboard.set_focus(state, None, SERIAL_COUNTER.next_serial());
    }
}

impl KeyboardShortcutsInhibitHandler for NeoDeskComp {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

impl TabletSeatHandler for NeoDeskComp {
    fn tablet_tool_image(
        &mut self,
        _tool: &smithay::backend::input::TabletToolDescriptor,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.cursor_status = image;
        self.needs_redraw = true;
    }
}

impl XWaylandKeyboardGrabHandler for NeoDeskComp {
    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<Self::KeyboardFocus> {
        Some(KeyboardFocusTarget::Wayland(surface.clone()))
    }
}

impl XdgForeignHandler for NeoDeskComp {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

impl XdgToplevelTagHandler for NeoDeskComp {}

impl XdgSystemBellHandler for NeoDeskComp {
    fn ring(&mut self, surface: Option<WlSurface>) {
        if let Some(surf) = surface {
            let mut root = surf;
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(ws) = self
                .windows
                .iter()
                .find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root.id()))
                .map(|m| m.workspace.clone())
            {
                self.mark_workspace_urgent(&ws);
            }
        }
    }
}

impl SecurityContextHandler for NeoDeskComp {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        let _ = self.loop_handle.insert_source(source, move |stream, (), state| {
            let client_data = std::sync::Arc::new(ClientState {
                compositor_state: CompositorClientState::default(),
                security_context: Some(context.clone()),
            });
            let _ = state.display_handle.insert_client(stream, client_data);
        });
    }
}

impl InputMethodHandler for NeoDeskComp {
    fn new_popup(&mut self, surface: InputMethodPopupSurface) {
        let _ = self.popups.track_popup(PopupKind::from(surface.clone()));
        self.input_method_popups.push(surface);
        self.needs_redraw = true;
    }

    fn dismiss_popup(&mut self, surface: InputMethodPopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = smithay::desktop::PopupManager::dismiss_popup(&parent, &PopupKind::from(surface.clone()));
        }
        self.input_method_popups.retain(|p| p != &surface);
        self.needs_redraw = true;
    }

    fn popup_repositioned(&mut self, _surface: InputMethodPopupSurface) {
        self.needs_redraw = true;
    }

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        let mut root = parent.clone();
        while let Some(up) = get_parent(&root) {
            root = up;
        }
        if let Some(managed) = self.windows.iter().find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root.id()))
            && let Some(rect) = self.space.element_geometry(&managed.window)
        {
            return rect;
        }
        self.outputs
            .first()
            .and_then(|o| self.space.output_geometry(o))
            .unwrap_or_else(|| Rectangle::from_size((1280, 800).into()))
    }
}

impl DrmLeaseHandler for NeoDeskComp {
    #[allow(clippy::expect_used)] // Smithay's DrmLeaseHandler returns `&mut DrmLeaseState` for registered DRM nodes only
    fn drm_lease_state(&mut self, node: DrmNode) -> &mut DrmLeaseState {
        self.drm_lease_states.get_mut(&node).expect("DrmLeaseState must exist for registered DRM node")
    }

    fn lease_request(&mut self, node: DrmNode, request: DrmLeaseRequest) -> Result<DrmLeaseBuilder, LeaseRejected> {
        let Some(mut handler) = self.drm_lease_request_fn.take() else {
            return Err(LeaseRejected::default());
        };
        let result = handler(node, request);
        self.drm_lease_request_fn = Some(handler);
        result
    }

    fn new_active_lease(&mut self, node: DrmNode, lease: DrmLease) {
        self.active_drm_leases.entry(node).or_default().push(lease);
    }

    fn lease_destroyed(&mut self, node: DrmNode, lease_id: u32) {
        if let Some(leases) = self.active_drm_leases.get_mut(&node) {
            leases.retain(|lease| lease.id() != lease_id);
        }
    }
}

delegate_compositor!(NeoDeskComp);
delegate_shm!(NeoDeskComp);
delegate_dmabuf!(NeoDeskComp);
delegate_drm_lease!(NeoDeskComp);
delegate_drm_syncobj!(NeoDeskComp);
delegate_fifo!(NeoDeskComp);
delegate_commit_timing!(NeoDeskComp);
delegate_tablet_manager!(NeoDeskComp);
delegate_xwayland_keyboard_grab!(NeoDeskComp);
delegate_xdg_foreign!(NeoDeskComp);
delegate_xdg_toplevel_tag!(NeoDeskComp);
delegate_xdg_system_bell!(NeoDeskComp);
delegate_security_context!(NeoDeskComp);
delegate_input_method_manager!(NeoDeskComp);
delegate_xdg_shell!(NeoDeskComp);
delegate_xdg_decoration!(NeoDeskComp);
delegate_layer_shell!(NeoDeskComp);
delegate_session_lock!(NeoDeskComp);
delegate_seat!(NeoDeskComp);
delegate_data_device!(NeoDeskComp);
delegate_primary_selection!(NeoDeskComp);
delegate_ext_data_control!(NeoDeskComp);
delegate_data_control!(NeoDeskComp);
delegate_idle_notify!(NeoDeskComp);
delegate_text_input_manager!(NeoDeskComp);
delegate_virtual_keyboard_manager!(NeoDeskComp);
delegate_pointer_constraints!(NeoDeskComp);
delegate_relative_pointer!(NeoDeskComp);
delegate_pointer_gestures!(NeoDeskComp);
delegate_keyboard_shortcuts_inhibit!(NeoDeskComp);
delegate_content_type!(NeoDeskComp);
delegate_alpha_modifier!(NeoDeskComp);
delegate_cursor_shape!(NeoDeskComp);
delegate_xdg_activation!(NeoDeskComp);
delegate_xdg_dialog!(NeoDeskComp);
delegate_foreign_toplevel_list!(NeoDeskComp);
delegate_presentation!(NeoDeskComp);
delegate_output!(NeoDeskComp);
delegate_fractional_scale!(NeoDeskComp);
delegate_viewporter!(NeoDeskComp);
delegate_single_pixel_buffer!(NeoDeskComp);
delegate_xwayland_shell!(NeoDeskComp);
