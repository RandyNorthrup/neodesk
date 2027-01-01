// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Menus close when the user turns to something else.
//!
//! An app hears of a click outside of its own windows from the compositor only. For a menu it asks for that with
//! `xdg_popup.grab`, and closes the menu when `popup_done` arrives.

use smithay::desktop::{PopupKind, PopupManager, find_popup_root_surface};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point};
use smithay::wayland::compositor::get_role;
use smithay::wayland::shell::wlr_layer::{LAYER_SURFACE_ROLE, Layer};

use crate::state::NeoDeskComp;

impl NeoDeskComp {
    /// An app opened `menu` with a grab.
    pub(crate) fn menu_opened(&mut self, menu: PopupKind) {
        self.menus.retain(IsAlive::alive);
        self.menus.push(menu);
    }

    /// A press at `pos` closes the menus of every app but the one that gets it, which closes its own as it likes.
    ///
    /// The panels in front of everything leave them open: the on-screen keyboard and the emoji panel type into the app,
    /// and a screenshot is to show the menu.
    pub(crate) fn close_menus_for_press(&mut self, pos: Point<f64, Logical>) {
        if self.menus.is_empty() || crate::backend::layer_surface_under(self, pos, Layer::Overlay).is_some() {
            return;
        }
        let pressed = crate::backend::surface_under(self, pos).map(|(surface, _)| surface);
        self.close_menus_of_others(pressed.as_ref());
    }

    /// The keyboard went to `focused`: another app's window, or nothing on an empty workspace, closes the menus.
    pub(crate) fn close_menus_for_focus(&mut self, focused: Option<&WlSurface>) {
        if focused.is_none_or(|surface| get_role(surface) != Some(LAYER_SURFACE_ROLE)) {
            self.close_menus_of_others(focused);
        }
    }

    fn close_menus_of_others(&mut self, surface: Option<&WlSurface>) {
        let is_same_app =
            |menu: &PopupKind| surface.is_some_and(|other| menu.wl_surface().id().same_client_as(&other.id()));
        let menus = std::mem::take(&mut self.menus).into_iter().filter(IsAlive::alive);
        let (staying, closing): (Vec<_>, Vec<_>) = menus.partition(is_same_app);
        self.menus = staying;
        for menu in closing {
            if let Ok(root) = find_popup_root_surface(&menu) {
                let _ = PopupManager::dismiss_popup(&root, &menu); // the ones that it opened close with it
                self.needs_redraw = true;
            }
        }
    }
}
