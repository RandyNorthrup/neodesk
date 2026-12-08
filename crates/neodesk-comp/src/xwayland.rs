// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Rootless `XWayland` server lifecycle and `X11Wm` window management for `neodesk-comp`.
//!
//! Enables legacy X11 Linux apps, Steam, and older Wine/Proton titles to map seamlessly alongside
//! native Wayland surfaces inside `NeoDeskComp::space`, propagating `DISPLAY=:N` automatically to
//! spawned clients. If `Xwayland` is not installed (e.g. minimal headless CI containers), startup
//! degrades gracefully without affecting native Wayland functionality.

use std::process::Stdio;

use smithay::desktop::Window;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::compositor::CompositorClientState;
use smithay::wayland::xwayland_shell::XWaylandShellHandler;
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
        true,
        Stdio::null(),
        Stdio::null(),
        |data| {
            data.insert_if_missing(CompositorClientState::default);
        },
    ) else {
        return Ok(false);
    };

    state
        .loop_handle
        .insert_source(xwayland, move |event, (), comp| match event {
            XWaylandEvent::Ready { x11_socket, display_number } => {
                if let Ok(wm) = X11Wm::start_wm(comp.loop_handle.clone(), x11_socket, client.clone()) {
                    comp.xwm = Some(wm);
                    comp.xwayland_display = Some(format!(":{display_number}"));
                }
            }
            XWaylandEvent::Error => {
                comp.xwm = None;
                comp.xwayland_display = None;
            }
        })
        .map_err(|err| format!("failed registering XWayland source: {err}"))?;
    Ok(true)
}

impl XWaylandShellHandler for NeoDeskComp {
    fn xwayland_shell_state(&mut self) -> &mut smithay::wayland::xwayland_shell::XWaylandShellState {
        &mut self.xwayland_shell_state
    }
}

impl XwmHandler for NeoDeskComp {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().unwrap_or_else(|| unreachable!("XwmHandler invoked only while X11Wm is active"))
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_mapped(true);
        let work_area = self.usable_work_area();
        let current = surface.geometry();
        let geo = if current.size.w > 0 && current.size.h > 0 { current } else { work_area };
        let _ = surface.configure(geo);
        let window = Window::new_x11_window(surface);
        self.register_window(window);
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let loc = surface.geometry().loc;
        let window = Window::new_x11_window(surface);
        self.space.map_element(window, loc, true);
        self.needs_redraw = true;
    }

    fn unmapped_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let addr = self
            .windows
            .iter()
            .find(|m| m.window.x11_surface().is_some_and(|x| x == &surface))
            .map(|m| m.address.clone());
        if let Some(address) = addr {
            if let Some(idx) = self.windows.iter().position(|m| m.address == address) {
                let removed = self.windows.remove(idx);
                self.space.unmap_elem(&removed.window);
                if let Some(handle) = removed.foreign_handle {
                    self.foreign_toplevel_list_state.remove_toplevel(&handle);
                }
                self.emit_event(&neodesk_core::compositor::neodesk::Event::WindowClosed { address });
            }
            self.relayout_workspace();
            self.focus_top_on_active_workspace();
        } else {
            let found = self.space.elements().find(|w| w.x11_surface().is_some_and(|x| x == &surface)).cloned();
            if let Some(win) = found {
                self.space.unmap_elem(&win);
            }
        }
        let _ = surface.set_mapped(false);
        self.needs_redraw = true;
    }

    fn destroyed_window(&mut self, _xwm: XwmId, _window: X11Surface) {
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
        let mut geo = surface.geometry();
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
            self.space.map_element(win, geometry.loc, false);
        }
        self.needs_redraw = true;
    }

    fn maximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_maximized(true);
        let _ = surface.configure(self.usable_work_area());
        self.needs_redraw = true;
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_maximized(false);
        self.relayout_workspace();
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_fullscreen(true);
        if let Some(m) = self.windows.iter_mut().find(|w| w.window.x11_surface().is_some_and(|x| x == &surface)) {
            m.fullscreen = true;
        }
        self.relayout_workspace();
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_fullscreen(false);
        if let Some(m) = self.windows.iter_mut().find(|w| w.window.x11_surface().is_some_and(|x| x == &surface)) {
            m.fullscreen = false;
        }
        self.relayout_workspace();
    }

    fn minimize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let addr = self
            .windows
            .iter()
            .find(|w| w.window.x11_surface().is_some_and(|x| x == &surface))
            .map(|w| w.address.clone());
        if let Some(address) = addr {
            self.minimise_window_by_address(&address);
        }
    }

    fn resize_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32, _resize_edge: ResizeEdge) {}

    fn move_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32) {}
}
