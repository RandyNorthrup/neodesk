// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Tells X11 programs that a native window is the active one.
//!
//! `_NET_ACTIVE_WINDOW` names the active X11 window, and smithay sets it to "none" while none has the keyboard. But it
//! is "none" for a moment, too, whenever a window closes and the next one doesn't have the keyboard yet, so programs
//! take no notice of that: a Windows game under `XWayland` never learned that the user had gone on to a native window
//! (no `WM_ACTIVATEAPP`). GNOME and KDE Plasma name a window of their own there, which belongs to no program. So does
//! this.
//!
//! It has its own connection to the X server, in a thread that may wait for answers: the compositor must not.

use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

use smithay::reexports::x11rb::connection::Connection as _;
use smithay::reexports::x11rb::protocol::Event;
use smithay::reexports::x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Window, WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use smithay::reexports::x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, NONE};
use smithay::xwayland::X11Surface;

/// What X11 programs are told about the active window.
#[derive(Debug)]
pub struct ActiveForX11 {
    conn: Arc<RustConnection>,
    /// Stands in for every native window.
    stand_in: Window,
    /// The window `_NET_ACTIVE_WINDOW` should name: `stand_in`, or the X11 window that has the keyboard.
    wanted: Arc<AtomicU32>,
}

impl ActiveForX11 {
    /// Connect to the X server at `display`.
    ///
    /// # Errors
    /// The X server can't be reached or refuses a request.
    pub fn start(display: &str) -> Result<Self, Box<dyn Error>> {
        let (conn, screen) = RustConnection::connect(Some(display))?;
        let root = conn.setup().roots.get(screen).ok_or("the X server has no screen")?.root;
        let property = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
        let stand_in = conn.generate_id()?;
        let unmanaged = CreateWindowAux::new().override_redirect(1);
        let kind = WindowClass::INPUT_ONLY;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            stand_in,
            root,
            -1,
            -1,
            1,
            1,
            0,
            kind,
            COPY_FROM_PARENT,
            &unmanaged,
        )?
        .check()?;
        let changes = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        conn.change_window_attributes(root, &changes)?.check()?;
        let (conn, wanted) = (Arc::new(conn), Arc::new(AtomicU32::new(NONE)));
        let property =
            ActiveProperty { conn: Arc::clone(&conn), root, property, stand_in, wanted: Arc::clone(&wanted) };
        // It ends with the X server, which closes the connection.
        thread::Builder::new().name("x11-active".to_owned()).spawn(move || property.keep_right())?;
        Ok(Self { conn, stand_in, wanted })
    }

    /// The connection, for other questions to this X server.
    #[must_use]
    pub fn connection(&self) -> Arc<RustConnection> {
        Arc::clone(&self.conn)
    }

    /// The keyboard is with `window`, or with no X11 window.
    pub fn set(&self, window: Option<&X11Surface>) {
        let wanted = window.map_or(self.stand_in, X11Surface::window_id);
        if self.wanted.swap(wanted, Ordering::AcqRel) != wanted {
            let wake = ClientMessageEvent::new(8, self.stand_in, AtomEnum::ANY, [0_u8; 20]);
            let _ = self.conn.send_event(false, self.stand_in, EventMask::NO_EVENT, wake);
            let _ = self.conn.flush();
        }
    }
}

/// The thread's side: `_NET_ACTIVE_WINDOW` itself.
struct ActiveProperty {
    conn: Arc<RustConnection>,
    root: Window,
    property: Atom,
    stand_in: Window,
    wanted: Arc<AtomicU32>,
}

impl ActiveProperty {
    /// Look at the property each time it changes or another window is wanted, until the X server is gone.
    fn keep_right(&self) {
        while let Ok(event) = self.conn.wait_for_event() {
            let concerns_it = match event {
                Event::PropertyNotify(change) => change.window == self.root && change.atom == self.property,
                Event::ClientMessage(_) => true,
                _ => false,
            };
            if concerns_it && self.correct().is_err() {
                return;
            }
        }
    }

    fn correct(&self) -> Result<(), Box<dyn Error>> {
        let value = self.conn.get_property(false, self.root, self.property, AtomEnum::WINDOW, 0, 1)?.reply()?;
        let now = value.value32().and_then(|mut windows| windows.next()).unwrap_or(NONE);
        if let Some(right) = correction(now, self.wanted.load(Ordering::Acquire), self.stand_in) {
            self.conn.change_property32(PropMode::REPLACE, self.root, self.property, AtomEnum::WINDOW, &[right])?;
            self.conn.flush()?;
        }
        Ok(())
    }
}

/// What to set `_NET_ACTIVE_WINDOW` to when it is `now`. Between two X11 windows it is smithay that sets it, once the
/// X server has moved the keyboard.
fn correction(now: Window, wanted: Window, stand_in: Window) -> Option<Window> {
    (now != wanted && (wanted == stand_in || now == stand_in)).then_some(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_stand_in_only_while_a_native_window_is_active() {
        const STAND_IN: Window = 7;
        const APP: Window = 20;
        const DIALOG: Window = 21;

        assert_eq!(correction(NONE, STAND_IN, STAND_IN), Some(STAND_IN));
        assert_eq!(correction(APP, STAND_IN, STAND_IN), Some(STAND_IN));
        assert_eq!(correction(STAND_IN, STAND_IN, STAND_IN), None);
        // The dialog has closed and its app doesn't have the keyboard yet: no word of another program.
        assert_eq!(correction(NONE, APP, STAND_IN), None);
        assert_eq!(correction(DIALOG, APP, STAND_IN), None);
        assert_eq!(correction(APP, APP, STAND_IN), None);
        // It has come late, after smithay named the app.
        assert_eq!(correction(STAND_IN, APP, STAND_IN), Some(APP));
    }
}
