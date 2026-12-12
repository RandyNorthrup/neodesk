// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Touchscreens: which monitor each touch device drives, and delivering each finger to the surface under it.
//!
//! libinput reports a touch as a fraction of the panel. The compositor maps it onto the monitor the panel belongs
//! to: the one the system assigned it (the udev `WL_OUTPUT` property), else the monitor whose physical size matches
//! the panel's, else the focused monitor. A finger keeps the surface it went down on until it lifts.

use smithay::backend::input::{AbsolutePositionEvent, Device as _, Event as _, InputBackend, TouchEvent as _};
use smithay::input::touch::{DownEvent, MotionEvent, UpEvent};
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use crate::state::NeoDeskComp;

/// The largest relative difference in width or height at which a touch panel and a monitor count as one screen.
const SIZE_MATCH_TOLERANCE: f64 = 0.15;

/// What a touch device reports about its panel.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchDevice {
    /// The panel's width and height in millimetres, when the device reports them.
    pub size_mm: Option<(f64, f64)>,
    /// The monitor the system assigned the device to (udev `WL_OUTPUT`), if any.
    pub output_hint: Option<String>,
}

/// One monitor a touch panel may belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorSize {
    /// Connector name.
    pub name: String,
    /// Physical width and height in millimetres from its EDID (0 x 0 when unknown).
    pub size_mm: (i32, i32),
}

/// The monitor `device` drives: its `WL_OUTPUT` monitor when that is connected, else the monitor whose physical size
/// matches the panel's within [`SIZE_MATCH_TOLERANCE`] (the closest one), else none: the caller then uses the
/// focused monitor.
#[must_use]
pub fn monitor_for(device: &TouchDevice, monitors: &[MonitorSize]) -> Option<String> {
    if let Some(hint) = &device.output_hint
        && monitors.iter().any(|m| &m.name == hint)
    {
        return Some(hint.clone());
    }
    let (width, height) = device.size_mm?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    monitors
        .iter()
        .filter(|m| m.size_mm.0 > 0 && m.size_mm.1 > 0)
        .map(|m| {
            let dw = (f64::from(m.size_mm.0) - width).abs() / width;
            let dh = (f64::from(m.size_mm.1) - height).abs() / height;
            (m, dw.max(dh))
        })
        .filter(|(_, difference)| *difference <= SIZE_MATCH_TOLERANCE)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(m, _)| m.name.clone())
}

/// Where a touch event lands in global logical coordinates: its fraction of the panel on the panel's monitor.
fn position<B: InputBackend, E: AbsolutePositionEvent<B>>(
    state: &NeoDeskComp,
    event: &E,
) -> Option<Point<f64, Logical>> {
    let output = state.touch_output(&event.device().id())?;
    let geo = state.space.output_geometry(&output)?;
    Some(geo.loc.to_f64() + event.position_transformed(geo.size))
}

/// A finger touched down: the first finger focuses the monitor and window under it, as a click does; every finger
/// goes to the surface under it.
pub(crate) fn down<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TouchDownEvent) {
    let Some(location) = position::<B, _>(state, event) else {
        return;
    };
    let slot = event.slot();
    if state.touch_slots.is_empty() {
        crate::handlers::focus_at(state, location);
    }
    state.touch_slots.insert(slot);
    let under = crate::backend::surface_under(state, location);
    if let Some(touch) = state.seat.get_touch() {
        let serial = SERIAL_COUNTER.next_serial();
        touch.down(state, under, &DownEvent { slot, location, serial, time: event.time_msec() });
    }
    state.needs_redraw = true;
}

/// A finger moved; it stays with the surface it went down on.
pub(crate) fn motion<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TouchMotionEvent) {
    let Some(location) = position::<B, _>(state, event) else {
        return;
    };
    let under = crate::backend::surface_under(state, location);
    if let Some(touch) = state.seat.get_touch() {
        touch.motion(state, under, &MotionEvent { slot: event.slot(), location, time: event.time_msec() });
    }
    state.needs_redraw = true;
}

/// A finger lifted.
pub(crate) fn up<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TouchUpEvent) {
    let slot = event.slot();
    state.touch_slots.remove(&slot);
    if let Some(touch) = state.seat.get_touch() {
        let serial = SERIAL_COUNTER.next_serial();
        touch.up(state, &UpEvent { slot, serial, time: event.time_msec() });
    }
}

/// The touch sequence was cancelled: every finger is gone.
pub(crate) fn cancel(state: &mut NeoDeskComp) {
    state.touch_slots.clear();
    if let Some(touch) = state.seat.get_touch() {
        touch.cancel(state);
    }
}

/// The end of one set of touch events that belong together.
pub(crate) fn frame(state: &mut NeoDeskComp) {
    if let Some(touch) = state.seat.get_touch() {
        touch.frame(state);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use smithay::backend::input::{
        Device, DeviceCapability, Event, InputBackend, InputEvent, TouchCancelEvent, TouchDownEvent, TouchEvent,
        TouchFrameEvent, TouchMotionEvent, TouchSlot, TouchUpEvent, UnusedEvent,
    };
    use smithay::reexports::calloop::EventLoop;
    use smithay::reexports::wayland_server::Display;
    use wayland_client::protocol::{
        wl_buffer, wl_compositor, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch,
    };
    use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
    use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

    use super::*;
    use crate::state::ClientState;

    /// The longest a test waits for the other side; a ceiling against a hang, not a measurement.
    const WAIT: Duration = Duration::from_secs(10);
    /// The precision of a Wayland fixed-point coordinate (24.8).
    const FIXED_EPSILON: f64 = 1.0 / 256.0;

    fn monitor(name: &str, width_mm: i32, height_mm: i32) -> MonitorSize {
        MonitorSize { name: name.to_owned(), size_mm: (width_mm, height_mm) }
    }

    /// A laptop panel, a 15.6-inch touch display and a 34-inch ultrawide, by their EDID sizes.
    fn desk() -> Vec<MonitorSize> {
        vec![monitor("eDP-1", 286, 179), monitor("DP-1", 344, 194), monitor("DP-4", 797, 334)]
    }

    #[test]
    fn a_touch_panel_drives_the_monitor_its_size_matches() {
        let panel = TouchDevice { size_mm: Some((345.0, 195.0)), output_hint: None };
        assert_eq!(monitor_for(&panel, &desk()), Some("DP-1".to_owned()));
    }

    #[test]
    fn a_connected_wl_output_hint_wins_and_a_disconnected_one_is_ignored() {
        let hinted = TouchDevice { size_mm: Some((345.0, 195.0)), output_hint: Some("DP-4".to_owned()) };
        assert_eq!(monitor_for(&hinted, &desk()), Some("DP-4".to_owned()));
        let stale = TouchDevice { size_mm: Some((345.0, 195.0)), output_hint: Some("HDMI-A-1".to_owned()) };
        assert_eq!(monitor_for(&stale, &desk()), Some("DP-1".to_owned()));
    }

    #[test]
    fn without_a_size_a_close_match_or_known_monitor_sizes_the_caller_decides() {
        assert_eq!(monitor_for(&TouchDevice { size_mm: None, output_hint: None }, &desk()), None);
        let far = TouchDevice { size_mm: Some((500.0, 300.0)), output_hint: None };
        assert_eq!(monitor_for(&far, &desk()), None, "no monitor within 15 %");
        let panel = TouchDevice { size_mm: Some((344.0, 194.0)), output_hint: None };
        assert_eq!(monitor_for(&panel, &[monitor("HDMI-A-1", 0, 0)]), None, "monitors without an EDID size");
        let broken = TouchDevice { size_mm: Some((0.0, 194.0)), output_hint: None };
        assert_eq!(monitor_for(&broken, &desk()), None);
    }

    /// The input side of the end-to-end test: touch only, as libinput delivers it (a fraction of the panel).
    struct TouchInput;

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct Panel(&'static str);

    impl Device for Panel {
        fn id(&self) -> String {
            self.0.to_owned()
        }
        fn name(&self) -> String {
            self.0.to_owned()
        }
        fn has_capability(&self, capability: DeviceCapability) -> bool {
            capability == DeviceCapability::Touch
        }
        fn usb_id(&self) -> Option<(u32, u32)> {
            None
        }
        fn syspath(&self) -> Option<PathBuf> {
            None
        }
    }

    /// One finger of one panel, at a fraction of the panel.
    struct Finger {
        panel: &'static str,
        slot: u32,
        x: f64,
        y: f64,
    }

    impl Event<TouchInput> for Finger {
        fn time(&self) -> u64 {
            0
        }
        fn device(&self) -> Panel {
            Panel(self.panel)
        }
    }

    impl TouchEvent<TouchInput> for Finger {
        fn slot(&self) -> TouchSlot {
            Some(self.slot).into()
        }
    }

    impl AbsolutePositionEvent<TouchInput> for Finger {
        fn x(&self) -> f64 {
            self.x
        }
        fn y(&self) -> f64 {
            self.y
        }
        fn x_transformed(&self, width: i32) -> f64 {
            self.x * f64::from(width)
        }
        fn y_transformed(&self, height: i32) -> f64 {
            self.y * f64::from(height)
        }
    }

    impl TouchDownEvent<TouchInput> for Finger {}
    impl TouchMotionEvent<TouchInput> for Finger {}
    impl TouchUpEvent<TouchInput> for Finger {}
    impl TouchCancelEvent<TouchInput> for Finger {}
    impl TouchFrameEvent<TouchInput> for Finger {}

    impl InputBackend for TouchInput {
        type Device = Panel;
        type KeyboardKeyEvent = UnusedEvent;
        type PointerAxisEvent = UnusedEvent;
        type PointerButtonEvent = UnusedEvent;
        type PointerMotionEvent = UnusedEvent;
        type PointerMotionAbsoluteEvent = UnusedEvent;
        type GestureSwipeBeginEvent = UnusedEvent;
        type GestureSwipeUpdateEvent = UnusedEvent;
        type GestureSwipeEndEvent = UnusedEvent;
        type GesturePinchBeginEvent = UnusedEvent;
        type GesturePinchUpdateEvent = UnusedEvent;
        type GesturePinchEndEvent = UnusedEvent;
        type GestureHoldBeginEvent = UnusedEvent;
        type GestureHoldEndEvent = UnusedEvent;
        type TouchDownEvent = Finger;
        type TouchUpEvent = Finger;
        type TouchMotionEvent = Finger;
        type TouchCancelEvent = Finger;
        type TouchFrameEvent = Finger;
        type TabletToolAxisEvent = UnusedEvent;
        type TabletToolProximityEvent = UnusedEvent;
        type TabletToolTipEvent = UnusedEvent;
        type TabletToolButtonEvent = UnusedEvent;
        type SwitchToggleEvent = UnusedEvent;
        type SpecialEvent = UnusedEvent;
    }

    /// What the test client's `wl_touch` received.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Touched {
        Down { on_own_window: bool, x: f64, y: f64 },
        Motion { x: f64, y: f64 },
        Up,
        Frame,
    }

    /// A real Wayland client with one window and a touch device.
    #[derive(Default)]
    struct Client {
        compositor: Option<wl_compositor::WlCompositor>,
        shm: Option<wl_shm::WlShm>,
        wm_base: Option<xdg_wm_base::XdgWmBase>,
        seat: Option<wl_seat::WlSeat>,
        touch: Option<wl_touch::WlTouch>,
        surface: Option<wl_surface::WlSurface>,
        touched: Vec<Touched>,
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
                    _ => {}
                }
            }
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for Client {
        fn event(
            state: &mut Self,
            seat: &wl_seat::WlSeat,
            event: wl_seat::Event,
            (): &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event
                && capabilities.contains(wl_seat::Capability::Touch)
                && state.touch.is_none()
            {
                state.touch = Some(seat.get_touch(qh, ()));
            }
        }
    }

    impl Dispatch<wl_touch::WlTouch, ()> for Client {
        fn event(
            state: &mut Self,
            _: &wl_touch::WlTouch,
            event: wl_touch::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let touched = match event {
                wl_touch::Event::Down { surface, x, y, .. } => {
                    Touched::Down { on_own_window: state.surface.as_ref() == Some(&surface), x, y }
                }
                wl_touch::Event::Motion { x, y, .. } => Touched::Motion { x, y },
                wl_touch::Event::Up { .. } => Touched::Up,
                wl_touch::Event::Frame => Touched::Frame,
                _ => return,
            };
            state.touched.push(touched);
        }
    }

    impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
        fn event(
            _: &mut Self,
            wm_base: &xdg_wm_base::XdgWmBase,
            event: xdg_wm_base::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = event {
                wm_base.pong(serial);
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

    wayland_client::delegate_noop!(Client: ignore wl_compositor::WlCompositor);
    wayland_client::delegate_noop!(Client: ignore wl_surface::WlSurface);
    wayland_client::delegate_noop!(Client: ignore wl_shm::WlShm);
    wayland_client::delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
    wayland_client::delegate_noop!(Client: ignore wl_buffer::WlBuffer);
    wayland_client::delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);

    /// The client's side: map one 200x100 window, say so, then collect touch events until a finger lifted and its
    /// frame closed.
    fn run_client(stream: UnixStream, mapped: &mpsc::Sender<()>) -> Result<Vec<Touched>, String> {
        let conn = Connection::from_socket(stream).map_err(|e| e.to_string())?;
        let mut queue = conn.new_event_queue::<Client>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut client = Client::default();
        queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        if client.touch.is_none() {
            return Err("the seat offers no touch device".to_owned());
        }
        let surface = client.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
        let xdg = client.wm_base.as_ref().ok_or("no xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_title("touch target".to_owned());
        surface.commit();
        queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        let (width, height): (i32, i32) = (200, 100);
        let file = tempfile::tempfile().map_err(|e| e.to_string())?;
        file.set_len(u64::try_from(width * height * 4).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let pool = client.shm.as_ref().ok_or("no wl_shm")?.create_pool(
            std::os::fd::AsFd::as_fd(&file),
            width * height * 4,
            &qh,
            (),
        );
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        client.surface = Some(surface.clone());
        queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        mapped.send(()).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + WAIT;
        while !(client.touched.contains(&Touched::Up) && client.touched.last() == Some(&Touched::Frame)) {
            if Instant::now() > deadline {
                return Err(format!("no complete touch sequence within {WAIT:?}: {:?}", client.touched));
            }
            queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        }
        Ok(client.touched)
    }

    #[test]
    fn a_finger_on_the_touch_display_reaches_the_window_under_it() -> Result<(), Box<dyn std::error::Error>> {
        let event_loop: EventLoop<'static, NeoDeskComp> = EventLoop::try_new()?;
        let mut display: Display<NeoDeskComp> = Display::new()?;
        let tmp = tempfile::tempdir()?;
        let mut state = NeoDeskComp::new(
            display.handle(),
            event_loop.handle(),
            event_loop.get_signal(),
            "wayland-touch-test".to_owned(),
            tmp.path().join("comp.sock"),
            tmp.path().join("events.sock"),
        );
        // The laptop panel first, then the touch display to its right (x 1280), with the panel's EDID size.
        state.add_output_with_phys("eDP-1", "laptop", 1280, 800, 60_000, 1.0, (286, 179));
        state.add_output_with_phys("DP-1", "touch display", 1920, 1080, 60_000, 1.0, (344, 194));
        state.add_touch_device("event9".to_owned(), TouchDevice { size_mm: Some((344.0, 194.0)), output_hint: None });
        state.focus_output("DP-1"); // the window opens on the touch display

        let (server_end, client_end) = UnixStream::pair()?;
        display.handle().insert_client(server_end, Arc::new(ClientState::default()))?;
        let (mapped_tx, mapped_rx) = mpsc::channel();
        let client = std::thread::spawn(move || run_client(client_end, &mapped_tx));

        let finger = |x, y| Finger { panel: "event9", slot: 0, x, y };
        // Longer than the client's own wait, so a missing touch fails with the client's report of what it received.
        let deadline = Instant::now() + 2 * WAIT;
        let mut touched = false;
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "the client did not finish within {WAIT:?}");
            display.dispatch_clients(&mut state)?;
            display.flush_clients()?;
            if !touched && mapped_rx.try_recv().is_ok() {
                // Focus is elsewhere when the finger comes down: only the panel's own monitor can take the touch.
                state.focus_output("eDP-1");
                // At 1 % and 2 % of the touch display: global (1299.2, 10.8) and (1318.4, 21.6).
                crate::backend::dispatch_input::<TouchInput>(
                    &mut state,
                    InputEvent::TouchDown { event: finger(0.01, 0.01) },
                    |_| {},
                );
                crate::backend::dispatch_input::<TouchInput>(
                    &mut state,
                    InputEvent::TouchFrame { event: finger(0.0, 0.0) },
                    |_| {},
                );
                crate::backend::dispatch_input::<TouchInput>(
                    &mut state,
                    InputEvent::TouchMotion { event: finger(0.02, 0.02) },
                    |_| {},
                );
                crate::backend::dispatch_input::<TouchInput>(
                    &mut state,
                    InputEvent::TouchFrame { event: finger(0.0, 0.0) },
                    |_| {},
                );
                crate::backend::dispatch_input::<TouchInput>(
                    &mut state,
                    InputEvent::TouchUp { event: finger(0.02, 0.02) },
                    |_| {},
                );
                crate::backend::dispatch_input::<TouchInput>(
                    &mut state,
                    InputEvent::TouchFrame { event: finger(0.0, 0.0) },
                    |_| {},
                );
                touched = true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let received = client.join().map_err(|_| "the client thread panicked")??;

        // The window tiles on the touch display with its surface at (1280 + 6, 6), so the finger lands 13.2 x 4.8
        // into it and moves to 32.4 x 15.6; then it lifts.
        let close = |a: f64, b: f64| (a - b).abs() <= FIXED_EPSILON;
        let [
            Touched::Down { on_own_window, x, y },
            Touched::Frame,
            Touched::Motion { x: mx, y: my },
            Touched::Frame,
            Touched::Up,
            Touched::Frame,
        ] = received.as_slice()
        else {
            panic!("unexpected touch sequence: {received:?}");
        };
        assert!(on_own_window, "the finger went to the window under it");
        assert!(close(*x, 13.2) && close(*y, 4.8), "down at ({x}, {y})");
        assert!(close(*mx, 32.4) && close(*my, 15.6), "moved to ({mx}, {my})");
        assert_eq!(state.focused_output_name.as_deref(), Some("DP-1"), "the touched monitor has focus");
        assert!(state.touch_slots.is_empty(), "no finger is left down");
        Ok(())
    }
}
