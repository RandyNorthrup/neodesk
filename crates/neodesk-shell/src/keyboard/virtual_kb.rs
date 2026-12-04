//! Native Wayland virtual keyboard emitter (`zwp_virtual_keyboard_v1`).

use std::io::Write;
use std::os::fd::AsFd;
use std::process::Command;
use std::time::Instant;

use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

const XKB_KEYMAP_FORMAT_V1: u32 = 1;
const KEY_PRESSED: u32 = 1;
const KEY_RELEASED: u32 = 0;

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ZwpVirtualKeyboardManagerV1>,
}

/// Active `zwp_virtual_keyboard_v1` connection held while the on-screen keyboard is visible.
pub struct VirtualKeyboard {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    keyboard: ZwpVirtualKeyboardV1,
    started: Instant,
}

impl VirtualKeyboard {
    /// Connect to the Wayland display and create a US-layout virtual keyboard.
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
        let manager = state
            .manager
            .clone()
            .ok_or_else(|| "compositor exposes no zwp_virtual_keyboard_manager_v1".to_owned())?;

        let keymap = compile_us_keymap()?;
        let fd = memfd_create("neodesk-osk-keymap", MFdFlags::MFD_CLOEXEC)
            .map_err(|err| format!("memfd_create failed: {err}"))?;
        let mut file = std::fs::File::from(fd);
        file.write_all(&keymap).map_err(|err| format!("write keymap memfd: {err}"))?;

        let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
        let size = u32::try_from(keymap.len()).unwrap_or(0);
        keyboard.keymap(XKB_KEYMAP_FORMAT_V1, file.as_fd(), size);
        queue.roundtrip(&mut state).map_err(|err| format!("virtual keyboard keymap roundtrip: {err}"))?;

        Ok(Self { conn, queue, state, keyboard, started: Instant::now() })
    }

    /// Tap Linux evdev `code` with XKB `modifiers` held.
    pub fn tap(&mut self, code: u32, modifiers: u32) {
        let ts = u32::try_from(self.started.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.keyboard.modifiers(modifiers, 0, 0, 0);
        self.keyboard.key(ts, code, KEY_PRESSED);
        self.keyboard.key(ts.saturating_add(1), code, KEY_RELEASED);
        self.keyboard.modifiers(0, 0, 0, 0);
        let _ = self.conn.flush();
        let _ = self.queue.dispatch_pending(&mut self.state);
    }
}

impl Drop for VirtualKeyboard {
    fn drop(&mut self) {
        self.keyboard.destroy();
        let _ = self.conn.flush();
    }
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
