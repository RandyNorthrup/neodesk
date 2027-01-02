// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Rootless `XWayland` server lifecycle and `X11Wm` window management for `neodesk-comp`.
//!
//! Enables legacy X11 Linux apps, Steam, and older Wine/Proton titles to map seamlessly alongside
//! native Wayland surfaces inside `NeoDeskComp::space`, propagating `DISPLAY=:N` automatically to
//! spawned clients. If `Xwayland` is not installed (e.g. minimal headless CI containers), startup
//! degrades gracefully without affecting native Wayland functionality.

use std::os::fd::OwnedFd;
use std::process::Stdio;

use smithay::desktop::Window;
use smithay::desktop::space::RenderZindex;
use smithay::reexports::x11rb::properties::WmHintsState;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::compositor::{CompositorClientState, with_states};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, current_data_device_selection_userdata, request_data_device_client_selection,
    set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_userdata, request_primary_client_selection,
    set_primary_selection,
};
use smithay::wayland::xwayland_shell::{XWaylandShellCachedState, XWaylandShellHandler};
use smithay::xwayland::xwm::{Reorder, ResizeEdge, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};

use crate::state::NeoDeskComp;

/// Spawn a rootless `XWayland` server attached to `state`'s Wayland display and `calloop`.
///
/// Returns `Ok(true)` if `XWayland` was launched, or `Ok(false)` if `Xwayland` is unavailable.
///
/// # Errors
/// Returns an error string only if registering the `XWayland` source on `calloop` fails.
pub fn start_xwayland(state: &mut NeoDeskComp) -> Result<bool, String> {
    let Ok((xwayland, client)) = XWayland::spawn(
        &state.display_handle,
        None,
        std::iter::empty::<(String, String)>(),
        std::iter::empty::<String>(),
        true,
        Stdio::null(),
        Stdio::null(),
        |data| {
            data.insert_if_missing(CompositorClientState::default);
        },
    ) else {
        return Ok(false);
    };

    let xwayland_client = client.clone();
    state.xwayland_client = Some(client.clone());
    state.sync_xwayland_client_scale();

    state
        .loop_handle
        .insert_source(xwayland, move |event, (), comp| match event {
            XWaylandEvent::Ready { x11_socket, display_number } => {
                comp.xwayland_client = Some(xwayland_client.clone());
                comp.sync_xwayland_client_scale();
                if let Ok(wm) = X11Wm::start_wm(
                    comp.loop_handle.clone(),
                    &comp.display_handle.clone(),
                    x11_socket,
                    xwayland_client.clone(),
                ) {
                    comp.xwm = Some(wm);
                    let display = format!(":{display_number}");
                    comp.xwayland_display = Some(display.clone());
                    comp.sync_xwayland_client_scale();
                    crate::log_line(&format!("XWayland ready on DISPLAY={display}"));
                    match crate::x11_active::ActiveForX11::start(&display) {
                        Ok(active) => comp.x11_active = Some(active),
                        Err(err) => crate::log_line(&format!("X11 apps are not told of native windows: {err}")),
                    }
                    match crate::x11_tray::X11TrayHost::start(&display) {
                        Ok(tray) => {
                            comp.x11_tray = Some(tray);
                            comp.sync_xwayland_client_scale();
                            comp.sync_x11_tray_work_areas();
                        }
                        Err(err) => crate::log_line(&format!("X11 system tray host did not start: {err}")),
                    }
                    comp.tell_x11_apps_who_is_active();
                }
            }
            XWaylandEvent::Error => {
                comp.xwm = None;
                comp.xwayland_client = None;
                comp.xwayland_display = None;
                comp.x11_active = None;
                comp.x11_tray = None;
            }
        })
        .map_err(|err| format!("failed registering XWayland source: {err}"))?;
    Ok(true)
}

/// The visible part of an X11 window that covers `bounds`: some toolkits draw a shadow around their windows and
/// tell its width in `_GTK_FRAME_EXTENTS`.
pub(crate) fn without_shadow(surface: &X11Surface, bounds: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    bounds - surface.frame_extents()
}

/// Give an X11 window the place in which its visible part fills `frame`.
pub(crate) fn place(surface: &X11Surface, frame: Rectangle<i32, Logical>) {
    let _ = surface.configure(frame + surface.frame_extents());
}

impl XWaylandShellHandler for NeoDeskComp {
    fn xwayland_shell_state(&mut self) -> &mut smithay::wayland::xwayland_shell::XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    fn surface_associated(
        &mut self,
        _xwm: XwmId,
        wl_surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        surface: X11Surface,
    ) {
        // The serial has done its work, which was to find the X11 window of this surface. Smithay leaves it in the
        // surface and would file the surface under it again with every picture that the window draws. Each time takes
        // memory until the window closes (Smithay/smithay#2310).
        with_states(&wl_surface, |states| {
            states.cached_state.get::<XWaylandShellCachedState>().pending().serial = None;
        });
        // Re-apply keyboard focus once XWayland associates a `wl_surface` with the currently
        // focused X11 window so `wl_keyboard::enter` is delivered alongside `WM_TAKE_FOCUS`.
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.current_focus() == Some(surface.clone().into())
        {
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            keyboard.set_focus(self, None, serial);
            keyboard.set_focus(self, Some(surface.into()), smithay::utils::SERIAL_COUNTER.next_serial());
        }
    }
}

/// Tell an X11 app whether its window is minimised. It learns that from `WM_STATE` and `_NET_WM_STATE_HIDDEN`: Wine only
/// restores a window once `WM_STATE` says that it is shown again.
pub(crate) fn tell_minimised(window: &Window, minimised: bool) {
    if let Some(x11) = window.x11_surface() {
        let _ = x11.set_hidden(minimised);
        // it stays mapped, as in GNOME; this sends `WM_STATE` at once
        let _ = x11.set_mapped(true);
    }
}

impl XwmHandler for NeoDeskComp {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().unwrap_or_else(|| unreachable!("XwmHandler invoked only while X11Wm is active"))
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn ping_acked(&mut self, _xwm: XwmId, window: X11Surface, _timestamp: u32) {
        self.x11_window_answered(&window);
    }

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if self.x11_tray.as_ref().is_some_and(|tray| tray.owns_window(surface.window_id())) {
            return;
        }
        let _ = surface.set_mapped(true);
        let work_area = self.usable_work_area();
        let current = surface.last_configure();
        let geo = if current.size.w > 0 && current.size.h > 0 { current } else { work_area };
        let _ = surface.configure(geo);
        let starts_minimised = surface.hints().is_some_and(|h| matches!(h.initial_state, Some(WmHintsState::Iconic)));
        self.register_window(Window::new_x11_window(surface.clone()));
        if starts_minimised {
            self.minimise_for_app(|window| window.x11_surface() == Some(&surface));
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        if self.x11_tray.as_ref().is_some_and(|tray| tray.owns_window(surface.window_id())) {
            return;
        }
        let loc = without_shadow(&surface, surface.last_configure()).loc;
        let window = Window::new_x11_window(surface);
        // A menu stays above the windows, whatever happens to them while it is open, and its app stays active.
        window.override_z_index(RenderZindex::Overlay.into());
        self.space.map_element(window, loc, false);
        self.needs_redraw = true;
    }

    fn unmapped_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        if !self.remove_window_by_x11(&surface) {
            let found = self.space.elements().find(|w| w.x11_surface().is_some_and(|x| x == &surface)).cloned();
            if let Some(win) = found {
                self.space.unmap_elem(&win);
            }
            let had_keyboard = self.seat.get_keyboard().and_then(|k| k.current_focus());
            if had_keyboard.is_some_and(|focus| focus == surface.clone().into()) {
                self.focus_top_on_active_workspace();
            }
        }
        let _ = surface.set_mapped(false);
        self.needs_redraw = true;
    }

    fn destroyed_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        self.remove_window_by_x11(&surface);
        self.prune_closed_windows();
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let cur = surface.last_configure();
        let mut geo = cur;
        if let Some(nx) = x {
            geo.loc.x = nx;
        }
        if let Some(ny) = y {
            geo.loc.y = ny;
        }
        if let Some(nw) = w {
            geo.size.w = i32::try_from(nw).unwrap_or(geo.size.w).max(1);
        }
        if let Some(nh) = h {
            geo.size.h = i32::try_from(nh).unwrap_or(geo.size.h).max(1);
        }
        let x11_scale = self
            .xwayland_client
            .as_ref()
            .and_then(|c| c.get_data::<smithay::xwayland::XWaylandClientData>())
            .map_or(1.0, |d| d.compositor_state.client_scale());
        if x11_scale > 1.0 && (w.is_some() || h.is_some()) {
            let win_id = surface.window_id();
            if geo.size != cur.size {
                self.x11_cfg_repeat = Some(crate::state::X11CfgRepeat {
                    win_id,
                    size: geo.size,
                    w_changed: geo.size.w != cur.size.w,
                    h_changed: geo.size.h != cur.size.h,
                    count: 0,
                });
            } else if let Some(prev) = self.x11_cfg_repeat
                && prev.win_id == win_id
                && prev.size == geo.size
            {
                let next = prev.count.saturating_add(1);
                if next >= 2 {
                    // Break HiDPI XWayland odd-pixel clamp ping-pong (e.g. client clamps to 1537 px,
                    // Smithay rounds 1537/2 up to 769 -> configures 1538 px -> client clamps again).
                    if (prev.h_changed || !prev.w_changed) && h.is_some() && geo.size.h > 1 {
                        geo.size.h -= 1;
                    }
                    if (prev.w_changed || !prev.h_changed) && w.is_some() && geo.size.w > 1 {
                        geo.size.w -= 1;
                    }
                    self.x11_cfg_repeat = None;
                } else {
                    self.x11_cfg_repeat = Some(crate::state::X11CfgRepeat { count: next, ..prev });
                }
            } else {
                self.x11_cfg_repeat = Some(crate::state::X11CfgRepeat {
                    win_id,
                    size: geo.size,
                    w_changed: w.is_some(),
                    h_changed: h.is_some(),
                    count: 1,
                });
            }
        }
        let _ = surface.configure(geo);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        let found = self.space.elements().find(|w| w.x11_surface().is_some_and(|x| x == &surface)).cloned();
        if let Some(win) = found {
            self.space.relocate_element(&win, without_shadow(&surface, geometry).loc);
        }
        self.needs_redraw = true;
    }

    fn maximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_maximized(false);
        self.relayout_workspace();
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_maximized(false);
        self.relayout_workspace();
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if let Some(idx) = self.windows.iter().position(|w| w.window.x11_surface() == Some(&surface)) {
            self.set_fullscreen(idx, true);
        } else {
            let _ = surface.set_fullscreen(true);
        }
        self.relayout_workspace();
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if let Some(idx) = self.windows.iter().position(|w| w.window.x11_surface() == Some(&surface)) {
            self.set_fullscreen(idx, false);
        } else {
            let _ = surface.set_fullscreen(false);
        }
        self.relayout_workspace();
    }

    fn modal_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_modal(true);
        self.relayout_workspace();
    }

    fn unmodal_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_modal(false);
        self.relayout_workspace();
    }

    fn minimize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        self.minimise_for_app(|window| window.x11_surface() == Some(&surface));
    }

    fn unminimize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        self.activate_for_x11_app(&surface);
    }

    fn active_window_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        _timestamp: u32,
        _currently_active_window: Option<X11Surface>,
    ) {
        self.activate_for_x11_app(&surface);
    }

    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, resize_edge: ResizeEdge) {
        if let Some(addr) = self
            .windows
            .iter()
            .find(|m| m.window.x11_surface().is_some_and(|x| x == &window))
            .map(|m| m.address.clone())
        {
            let mode = match resize_edge {
                ResizeEdge::Top => {
                    crate::state::GrabMode::Resize { top: true, bottom: false, left: false, right: false }
                }
                ResizeEdge::Bottom => {
                    crate::state::GrabMode::Resize { top: false, bottom: true, left: false, right: false }
                }
                ResizeEdge::Left => {
                    crate::state::GrabMode::Resize { top: false, bottom: false, left: true, right: false }
                }
                ResizeEdge::Right => {
                    crate::state::GrabMode::Resize { top: false, bottom: false, left: false, right: true }
                }
                ResizeEdge::TopLeft => {
                    crate::state::GrabMode::Resize { top: true, bottom: false, left: true, right: false }
                }
                ResizeEdge::TopRight => {
                    crate::state::GrabMode::Resize { top: true, bottom: false, left: false, right: true }
                }
                ResizeEdge::BottomLeft => {
                    crate::state::GrabMode::Resize { top: false, bottom: true, left: true, right: false }
                }
                ResizeEdge::BottomRight => {
                    crate::state::GrabMode::Resize { top: false, bottom: true, left: false, right: true }
                }
            };
            self.begin_window_grab(&addr, mode, None);
        }
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        if let Some(addr) = self
            .windows
            .iter()
            .find(|m| m.window.x11_surface().is_some_and(|x| x == &window))
            .map(|m| m.address.clone())
        {
            self.begin_window_grab(&addr, crate::state::GrabMode::Move, None);
        }
    }

    fn property_notify(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        property: smithay::xwayland::xwm::WmWindowProperty,
    ) {
        if matches!(
            property,
            smithay::xwayland::xwm::WmWindowProperty::TransientFor
                | smithay::xwayland::xwm::WmWindowProperty::WindowType
                | smithay::xwayland::xwm::WmWindowProperty::Title
        ) {
            let win = self
                .windows
                .iter()
                .find(|m| m.window.x11_surface().is_some_and(|x| x == &surface))
                .map(|m| m.window.clone());
            if let Some(window) = win {
                self.sync_child_parent_relationship(&window);
            }
        }
        if matches!(property, smithay::xwayland::xwm::WmWindowProperty::FrameExtents) {
            let menu = self
                .space
                .elements()
                .find(|w| w.x11_surface().is_some_and(|x| x == &surface && x.is_override_redirect()))
                .cloned();
            if let Some(menu) = menu {
                self.space.map_element(menu, without_shadow(&surface, surface.last_configure()).loc, false);
                self.needs_redraw = true;
            } else {
                self.relayout_workspace();
            }
        }
        if matches!(property, smithay::xwayland::xwm::WmWindowProperty::Hints)
            && surface.hints().is_some_and(|h| h.urgent)
            && let Some(ws) = self
                .windows
                .iter()
                .find(|m| m.window.x11_surface().is_some_and(|x| x == &surface))
                .map(|m| m.workspace.clone())
        {
            self.mark_workspace_urgent(&ws);
        }
    }

    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        // Bridge clipboard & primary selection freely to XWayland while the session is unlocked.
        !self.is_locked()
    }

    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        match selection {
            SelectionTarget::Clipboard => {
                let _ = request_data_device_client_selection(&self.seat, mime_type, fd);
            }
            SelectionTarget::Primary => {
                let _ = request_primary_client_selection(&self.seat, mime_type, fd);
            }
        }
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, mime_types, ());
            }
            SelectionTarget::Primary => {
                set_primary_selection(&self.display_handle, &self.seat, mime_types, ());
            }
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&self.seat).is_some() {
                    clear_data_device_selection(&self.display_handle, &self.seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&self.seat).is_some() {
                    clear_primary_selection(&self.display_handle, &self.seat);
                }
            }
        }
    }
}
