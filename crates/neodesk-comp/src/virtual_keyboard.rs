// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Virtual keyboards: programs that type, such as input methods and automation tools.
//!
//! Each brings its own keymap, which counts while it types. The user's keymap is back with the next key of a real
//! keyboard, with the same layout and locks as before.

use smithay::backend::input::{Event as _, InputEvent, KeyState, KeyboardKeyEvent as _};
use smithay::input::keyboard::{FilterResult, KeymapFile};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::input_method::InputMethodSeat as _;
use smithay::wayland::virtual_keyboard::{
    VirtualKeyboardBackend, VirtualKeyboardDevice, VirtualKeyboardHandler, VirtualKeyboardSpecialEvent,
};

use crate::state::NeoDeskComp;

/// The user's keymap, kept while a virtual keyboard types with another one.
#[derive(Debug)]
pub struct OwnKeymap {
    file: KeymapFile,
    locked: u32,
    layout: u32,
}

impl NeoDeskComp {
    fn use_keymap_of(&mut self, device: &VirtualKeyboardDevice) {
        let Some(file) = device.keymap() else {
            self.use_own_keymap(); // it types with the one of the user
            return;
        };
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let current = keyboard.keymap_file();
        if file.id() == current.id() {
            return;
        }
        let mods = keyboard.modifier_state().serialized;
        self.own_keymap.get_or_insert(OwnKeymap { file: current, locked: mods.locked, layout: mods.layout_effective });
        if let Err(err) = keyboard.set_keymap_from_keymap_file(self, file) {
            crate::log_line(&format!("the keymap of a virtual keyboard doesn't work: {err}"));
        }
    }

    /// Go back to the user's keymap after a virtual keyboard has typed.
    pub(crate) fn use_own_keymap(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let Some(own) = self.own_keymap.take() else {
            return;
        };
        if let Err(err) = keyboard.set_keymap_from_keymap_file(self, own.file) {
            crate::log_line(&format!("the keymap of the keyboard doesn't work: {err}"));
        }
        let depressed = keyboard.modifier_state().serialized.depressed;
        keyboard.with_xkb_state(self, |mut xkb| xkb.set_modifier_mask(depressed, 0, own.locked, own.layout));
    }
}

impl VirtualKeyboardHandler for NeoDeskComp {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        match event {
            InputEvent::Keyboard { event } => {
                let device = event.device();
                self.use_keymap_of(&device);
                let (code, state, time) = (event.key_code(), event.state(), event.time());
                if state == KeyState::Pressed {
                    self.note_key_press();
                }
                let serial = SERIAL_COUNTER.next_serial();
                let input_method = self.seat.input_method().keyboard_grab_client();
                if input_method.is_some() && input_method == device.client() {
                    // it hands on a key that it was given and has no use for
                    keyboard.input_forward_bypassing_grab(self, code, state, serial, time, true);
                } else {
                    keyboard.input_from_source(device.source(), self, code, state, serial, time, |_, _, _| {
                        FilterResult::<()>::Forward
                    });
                }
            }
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers {
                device,
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            }) => {
                self.use_keymap_of(&device);
                keyboard.with_xkb_state(self, |mut xkb| {
                    xkb.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group);
                });
            }
            InputEvent::DeviceRemoved { .. } => self.use_own_keymap(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)] // Test-only assertions

    use std::io::{Read as _, Seek as _, Write as _};
    use std::os::fd::AsFd as _;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use smithay::backend::input::InputTime;
    use smithay::input::keyboard::xkb;
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;
    use wayland_client::protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
    };
    use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
    use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
    use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
        zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    };

    use super::*;
    use crate::state::ClientState;

    /// The longest a test waits for the other side; a ceiling against a hang, not a measurement.
    const WAIT: Duration = Duration::from_secs(10);
    const EVDEV_TO_XKB: u32 = 8;
    const CAPS_LOCK: u32 = 58;
    const KEY_A: u32 = 30;
    const KEY_Y: u32 = 21;
    const LOCK_MASK: u32 = 2;

    /// What the window's `wl_keyboard` received.
    #[derive(Debug, Clone, PartialEq)]
    enum Typed {
        /// The keymap has the letter z where the US one has y.
        Keymap {
            german: bool,
        },
        /// A key went down.
        Key(u32),
        Locks(u32),
    }

    /// A Wayland client that has a window and a virtual keyboard.
    #[derive(Default)]
    struct Client {
        compositor: Option<wl_compositor::WlCompositor>,
        shm: Option<wl_shm::WlShm>,
        wm_base: Option<xdg_wm_base::XdgWmBase>,
        seat: Option<wl_seat::WlSeat>,
        manager: Option<ZwpVirtualKeyboardManagerV1>,
        typed: Vec<Typed>,
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for Client {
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
                    "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), qh, ())),
                    "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                    "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
                    "wl_seat" => state.seat = Some(registry.bind(name, version.min(7), qh, ())),
                    "zwp_virtual_keyboard_manager_v1" => state.manager = Some(registry.bind(name, 1, qh, ())),
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
        fn event(
            state: &mut Self,
            _: &wl_keyboard::WlKeyboard,
            event: wl_keyboard::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let typed = match event {
                wl_keyboard::Event::Keymap { fd, size, .. } => {
                    let mut text = vec![0; usize::try_from(size).expect("size")];
                    let mut file = std::fs::File::from(fd);
                    file.rewind().and_then(|()| file.read_exact(&mut text)).expect("keymap");
                    let text = String::from_utf8_lossy(&text).trim_end_matches('\0').to_owned();
                    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                    let (format, flags) = (xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS);
                    let keymap = xkb::Keymap::new_from_string(&context, text, format, flags).expect("a valid keymap");
                    let letter = keymap.key_get_syms_by_level((KEY_Y + EVDEV_TO_XKB).into(), 0, 0);
                    Typed::Keymap { german: letter == [xkb::Keysym::z] }
                }
                wl_keyboard::Event::Key { key, state: WEnum::Value(wl_keyboard::KeyState::Pressed), .. } => {
                    Typed::Key(key)
                }
                wl_keyboard::Event::Modifiers { mods_locked, .. } => Typed::Locks(mods_locked),
                _ => return,
            };
            if state.typed.last() != Some(&typed) {
                state.typed.push(typed);
            }
        }
    }

    impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
        fn event(
            _: &mut Self,
            surface: &xdg_surface::XdgSurface,
            event: xdg_surface::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                surface.ack_configure(serial);
            }
        }
    }

    wayland_client::delegate_noop!(Client: ignore xdg_wm_base::XdgWmBase);
    wayland_client::delegate_noop!(Client: ignore wl_seat::WlSeat);
    wayland_client::delegate_noop!(Client: ignore wl_compositor::WlCompositor);
    wayland_client::delegate_noop!(Client: ignore wl_surface::WlSurface);
    wayland_client::delegate_noop!(Client: ignore wl_shm::WlShm);
    wayland_client::delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
    wayland_client::delegate_noop!(Client: ignore wl_buffer::WlBuffer);
    wayland_client::delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);
    wayland_client::delegate_noop!(Client: ignore ZwpVirtualKeyboardManagerV1);
    wayland_client::delegate_noop!(Client: ignore ZwpVirtualKeyboardV1);

    fn german_keymap() -> String {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(&context, "", "", "de", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("the German keymap")
            .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
    }

    fn wait_for(queue: &mut EventQueue<Client>, client: &mut Client, last: &Typed) {
        let deadline = Instant::now() + WAIT;
        while !client.typed.contains(last) {
            assert!(Instant::now() < deadline, "no {last:?}: {:?}", client.typed);
            queue.roundtrip(client).expect("roundtrip");
        }
    }

    /// The client's side: map a window, type y on a German virtual keyboard once the real one has locked the capital
    /// letters, and wait for an A of the real one.
    fn run_client(stream: UnixStream, step: &mpsc::Sender<()>) -> Vec<Typed> {
        let conn = Connection::from_socket(stream).expect("connection");
        let mut queue = conn.new_event_queue::<Client>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut client = Client::default();
        queue.roundtrip(&mut client).expect("roundtrip");
        let seat = client.seat.clone().expect("wl_seat");
        let _keyboard = seat.get_keyboard(&qh, ());
        let surface = client.compositor.as_ref().expect("wl_compositor").create_surface(&qh, ());
        let xdg = client.wm_base.as_ref().expect("xdg_wm_base").get_xdg_surface(&surface, &qh, ());
        let _toplevel = xdg.get_toplevel(&qh, ());
        surface.commit();
        queue.roundtrip(&mut client).expect("roundtrip");
        let file = tempfile::tempfile().expect("file");
        file.set_len(4).expect("size");
        let pool = client.shm.as_ref().expect("wl_shm").create_pool(file.as_fd(), 4, &qh, ());
        let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        queue.roundtrip(&mut client).expect("roundtrip");

        step.send(()).expect("the window is there");
        wait_for(&mut queue, &mut client, &Typed::Locks(LOCK_MASK));
        let keymap = german_keymap();
        let mut file = tempfile::tempfile().expect("file");
        file.write_all(keymap.as_bytes()).and_then(|()| file.write_all(&[0])).expect("keymap");
        let virtual_keyboard = client.manager.as_ref().expect("manager").create_virtual_keyboard(&seat, &qh, ());
        let size = u32::try_from(keymap.len() + 1).expect("size");
        virtual_keyboard.keymap(wl_keyboard::KeymapFormat::XkbV1.into(), file.as_fd(), size);
        virtual_keyboard.key(1, KEY_Y, 1);
        virtual_keyboard.key(2, KEY_Y, 0);
        wait_for(&mut queue, &mut client, &Typed::Key(KEY_Y));

        step.send(()).expect("the virtual keyboard has typed");
        wait_for(&mut queue, &mut client, &Typed::Key(KEY_A));
        client.typed
    }

    #[test]
    fn the_keymap_and_the_locks_of_the_user_are_back_after_a_virtual_keyboard() -> Result<(), Box<dyn std::error::Error>>
    {
        let event_loop: EventLoop<'static, NeoDeskComp> = EventLoop::try_new()?;
        let mut display: Display<NeoDeskComp> = Display::new()?;
        let tmp = tempfile::tempdir()?;
        let mut state = NeoDeskComp::new(
            display.handle(),
            event_loop.handle(),
            event_loop.get_signal(),
            "wayland-keyboard-test".to_owned(),
            tmp.path().join("comp.sock"),
            tmp.path().join("events.sock"),
        );
        state.add_output_with_phys("DP-1", "monitor", 1280, 800, 60_000, 1.0, (344, 194));
        let (server_end, client_end) = UnixStream::pair()?;
        display.handle().insert_client(server_end, Arc::new(ClientState::default()))?;
        let (step_tx, step_rx) = mpsc::channel();
        let client = std::thread::spawn(move || run_client(client_end, &step_tx));

        let mut keys = [CAPS_LOCK, KEY_A].into_iter();
        let deadline = Instant::now() + 3 * WAIT;
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "the client did not finish");
            display.dispatch_clients(&mut state)?;
            if step_rx.try_recv().is_ok()
                && let Some(key) = keys.next()
            {
                if key == KEY_A {
                    assert!(state.asked_at.is_none(), "a key of the virtual keyboard counts as typing");
                }
                for key_state in [KeyState::Pressed, KeyState::Released] {
                    state.dispatch_keyboard_key(
                        (key + EVDEV_TO_XKB).into(),
                        key_state,
                        InputTime::now(),
                        false,
                        |_| {},
                    );
                }
                // as a finger on the on-screen keyboard does
                state.asked_at = Some(Instant::now());
            }
            display.flush_clients()?;
            std::thread::sleep(Duration::from_millis(1));
        }
        let typed = client.join().map_err(|_| "the client thread panicked")?;
        let start = typed.iter().position(|t| *t == Typed::Locks(LOCK_MASK)).ok_or("no lock")?;
        assert_eq!(
            typed[start..].iter().filter(|t| !matches!(t, Typed::Key(CAPS_LOCK))).collect::<Vec<_>>(),
            [
                &Typed::Locks(LOCK_MASK),
                &Typed::Keymap { german: true },
                &Typed::Locks(0),
                &Typed::Key(KEY_Y),
                &Typed::Keymap { german: false },
                &Typed::Locks(0),
                &Typed::Locks(LOCK_MASK),
                &Typed::Key(KEY_A),
            ],
            "{typed:?}"
        );
        Ok(())
    }
}
