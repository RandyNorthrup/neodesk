// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Wayland virtual keyboard emitter (`zwp_virtual_keyboard_v1`) supporting both
//! zero-latency US hardware scancodes and direct Unicode emoji/symbol injection (without touching the clipboard).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::process::Command;
use std::time::Instant;

use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

const XKB_KEYMAP_FORMAT_V1: u32 = 1;
const KEY_PRESSED: u32 = 1;
const KEY_RELEASED: u32 = 0;
/// XKB keycodes equal Linux evdev scancodes plus 8.
const XKB_EVDEV_OFFSET: u32 = 8;
/// Starting evdev scancode reserved on the dedicated Unicode virtual keyboard (avoiding 0).
const UNICODE_EVDEV_START: u32 = 1;
/// Maximum distinct codepoints in a single emoji/symbol string (evdev keycodes 1..=200).
const MAX_UNICODE_SLOTS: usize = 200;

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ZwpVirtualKeyboardManagerV1>,
}

/// Active `zwp_virtual_keyboard_v1` connection held while the on-screen keyboard is visible.
///
/// Keeps a single permanent US-layout virtual keyboard bound to the seat so compositors such as Hyprland never
/// promote an empty secondary virtual keyboard to the `main` device. Direct Unicode emoji/symbol injection creates a
/// short-lived virtual keyboard on demand and destroys it immediately after roundtripping, leaving the clipboard
/// untouched.
pub struct VirtualKeyboard {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    seat: wl_seat::WlSeat,
    manager: ZwpVirtualKeyboardManagerV1,
    keyboard: ZwpVirtualKeyboardV1,
    us_keymap: Vec<u8>,
    started: Instant,
}

impl VirtualKeyboard {
    /// Connect to the Wayland display and create the US-layout virtual keyboard handle.
    ///
    /// # Errors
    /// Returns an error if the display cannot be reached, the compositor lacks `zwp_virtual_keyboard_manager_v1`, or
    /// keymap upload fails.
    pub fn connect() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|err| format!("no Wayland display: {err}"))?;
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|err| format!("wayland roundtrip failed: {err}"))?;

        let seat = state.seat.clone().ok_or_else(|| "compositor exposes no wl_seat".to_owned())?;
        let manager =
            state.manager.clone().ok_or_else(|| "compositor exposes no zwp_virtual_keyboard_manager_v1".to_owned())?;

        let us_keymap = compile_us_keymap()?;
        let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
        upload_keymap(&keyboard, "neodesk-osk-keymap", &us_keymap)?;
        queue.roundtrip(&mut state).map_err(|err| format!("virtual keyboard keymap roundtrip: {err}"))?;

        Ok(Self { conn, queue, state, seat, manager, keyboard, us_keymap, started: Instant::now() })
    }

    /// Clear any held modifier state (`Shift`, `Ctrl`, `Alt`, `Super`) on the virtual keyboard.
    pub fn clear_modifiers(&mut self) {
        self.keyboard.modifiers(0, 0, 0, 0);
        let _ = self.conn.flush();
        let _ = self.queue.dispatch_pending(&mut self.state);
    }

    /// Tap Linux evdev `code` with XKB `modifiers` held on the permanent US virtual keyboard.
    pub fn tap(&mut self, code: u32, modifiers: u32) {
        let ts = u32::try_from(self.started.elapsed().as_millis()).unwrap_or(u32::MAX);
        if modifiers != 0 {
            self.keyboard.modifiers(modifiers, 0, 0, 0);
        }
        self.keyboard.key(ts, code, KEY_PRESSED);
        self.keyboard.key(ts.saturating_add(1), code, KEY_RELEASED);
        if modifiers != 0 {
            self.keyboard.modifiers(0, 0, 0, 0);
        }
        let _ = self.conn.flush();
        let _ = self.queue.dispatch_pending(&mut self.state);
    }

    /// Type an arbitrary Unicode string (such as an emoji, skin-toned sequence, or math symbol) directly into the
    /// focused Wayland window via a short-lived XKB `Uxxxx` virtual keyboard, leaving the clipboard untouched.
    ///
    /// # Errors
    /// Returns an error if the temporary memfd keymap upload or Wayland roundtrip fails.
    pub fn type_unicode_str(&mut self, text: &str) -> Result<(), String> {
        let (keymap, codes) = unicode_keymap_for(text);
        if codes.is_empty() {
            return Ok(());
        }
        let qh = self.queue.handle();
        let unicode_kb = self.manager.create_virtual_keyboard(&self.seat, &qh, ());
        let upload = upload_keymap(&unicode_kb, "neodesk-osk-unicode", &keymap);
        if let Err(err) = upload {
            unicode_kb.destroy();
            let _ = self.conn.flush();
            return Err(err);
        }
        let round = self.queue.roundtrip(&mut self.state);
        if let Err(err) = round {
            unicode_kb.destroy();
            let _ = self.conn.flush();
            return Err(format!("unicode keymap roundtrip: {err}"));
        }
        for code in codes {
            let ts = u32::try_from(self.started.elapsed().as_millis()).unwrap_or(u32::MAX);
            unicode_kb.key(ts, code, KEY_PRESSED);
            unicode_kb.key(ts.saturating_add(1), code, KEY_RELEASED);
        }
        let _ = self.queue.roundtrip(&mut self.state);
        unicode_kb.destroy();
        // Smithay shares one VirtualKeyboardHandle per wl_seat across all zwp_virtual_keyboard_v1 objects,
        // so re-upload the full US keymap and push a zero-modifier update to restore the client's keymap
        // immediately before any subsequent ASCII key tap (or user typing).
        let _ = upload_keymap(&self.keyboard, "neodesk-osk-keymap", &self.us_keymap);
        self.keyboard.modifiers(0, 0, 0, 0);
        let _ = self.queue.roundtrip(&mut self.state);
        Ok(())
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        self.keyboard.destroy();
        let _ = self.conn.flush();
    }
}

/// Build a minimal, NUL-terminated XKB keymap mapping every distinct Unicode scalar in `text` to an XKB `Uxxxx`
/// keysym, plus the ordered list of Linux evdev scancodes to tap in sequence.
#[must_use]
pub fn unicode_keymap_for(text: &str) -> (Vec<u8>, Vec<u32>) {
    let mut slot_of: HashMap<char, u32> = HashMap::new();
    let mut distinct: Vec<(u32, char)> = Vec::new();
    let mut sequence: Vec<u32> = Vec::new();

    for ch in text.chars() {
        if let Some(&evdev) = slot_of.get(&ch) {
            sequence.push(evdev);
            continue;
        }
        if distinct.len() >= MAX_UNICODE_SLOTS {
            break;
        }
        let evdev = UNICODE_EVDEV_START + u32::try_from(distinct.len()).unwrap_or(0);
        slot_of.insert(ch, evdev);
        distinct.push((evdev, ch));
        sequence.push(evdev);
    }

    if distinct.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let max_xkb = XKB_EVDEV_OFFSET + UNICODE_EVDEV_START + u32::try_from(distinct.len()).unwrap_or(1);
    let mut map = String::with_capacity(512);
    let _ = writeln!(map, "xkb_keymap {{");
    let _ = writeln!(map, "xkb_keycodes \"neodesk_unicode\" {{");
    let _ = writeln!(map, "  minimum = 8;");
    let _ = writeln!(map, "  maximum = {max_xkb};");
    for &(evdev, _) in &distinct {
        let xkb_code = evdev + XKB_EVDEV_OFFSET;
        let _ = writeln!(map, "  <K{evdev:03}> = {xkb_code};");
    }
    let _ = writeln!(map, "}};");
    let _ = writeln!(map, "xkb_types \"neodesk_unicode\" {{");
    let _ = writeln!(map, "  type \"ONE_LEVEL\" {{ modifiers = none; }};");
    let _ = writeln!(map, "}};");
    let _ = writeln!(map, "xkb_compatibility \"neodesk_unicode\" {{}};");
    let _ = writeln!(map, "xkb_symbols \"neodesk_unicode\" {{");
    for &(evdev, ch) in &distinct {
        let cp = u32::from(ch);
        let _ = writeln!(map, "  key <K{evdev:03}> {{ [ U{cp:04X} ] }};");
    }
    let _ = writeln!(map, "}};");
    let _ = writeln!(map, "}};");

    let mut bytes = map.into_bytes();
    bytes.push(0);
    (bytes, sequence)
}

fn upload_keymap(keyboard: &ZwpVirtualKeyboardV1, name: &str, keymap: &[u8]) -> Result<(), String> {
    let fd = memfd_create(name, MFdFlags::MFD_CLOEXEC).map_err(|err| format!("memfd_create failed: {err}"))?;
    let mut file = std::fs::File::from(fd);
    file.write_all(keymap).map_err(|err| format!("write keymap memfd: {err}"))?;
    file.seek(SeekFrom::Start(0)).map_err(|err| format!("seek keymap memfd: {err}"))?;
    let size = u32::try_from(keymap.len()).unwrap_or(0);
    keyboard.keymap(XKB_KEYMAP_FORMAT_V1, file.as_fd(), size);
    Ok(())
}

fn compile_us_keymap() -> Result<Vec<u8>, String> {
    let out = Command::new("xkbcli")
        .args(["compile-keymap", "--layout", "us"])
        .output()
        .map_err(|err| format!("run xkbcli compile-keymap: {err}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err("xkbcli compile-keymap returned empty output".to_owned());
    }
    let mut bytes = out.stdout;
    if bytes.last() != Some(&0) {
        bytes.push(0);
    }
    Ok(bytes)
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
        if let wl_registry::Event::Global { name, interface, .. } = event {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" if state.manager.is_none() => {
                    state.manager = Some(registry.bind(name, 1, qh, ()));
                }
                _ => {}
            }
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(
                _: &mut Self,
                _: &$proxy,
                _: <$proxy as Proxy>::Event,
                (): &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {}
        }
    )*};
}

ignore_events!(wl_seat::WlSeat, ZwpVirtualKeyboardManagerV1, ZwpVirtualKeyboardV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_keymap_encodes_skin_toned_emoji_and_deduplicates() {
        let (bytes, codes) = unicode_keymap_for("👍\u{1F3FD}");
        assert_eq!(bytes.last(), Some(&0), "XKB keymaps must be NUL-terminated");
        let text = std::str::from_utf8(&bytes[..bytes.len() - 1]).expect("utf8 keymap");
        assert!(text.contains("U1F44D"), "thumbs-up codepoint missing: {text}");
        assert!(text.contains("U1F3FD"), "medium skin-tone modifier missing: {text}");
        assert_eq!(codes, vec![1, 2]);

        let (dup_bytes, dup_codes) = unicode_keymap_for("🔥🔥");
        let dup_text = std::str::from_utf8(&dup_bytes[..dup_bytes.len() - 1]).expect("utf8 keymap");
        assert_eq!(dup_codes, vec![1, 1], "repeated codepoints reuse the same evdev slot");
        assert_eq!(dup_text.matches("U1F525").count(), 1);

        let (empty_bytes, empty_codes) = unicode_keymap_for("");
        assert_eq!(empty_bytes, Vec::<u8>::new());
        assert_eq!(empty_codes, Vec::<u32>::new());
    }
}
