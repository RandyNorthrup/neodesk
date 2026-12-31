// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Touchscreens: which monitor each touch device drives, and delivering each finger to the surface under it.
//!
//! libinput reports a touch as a fraction of the panel. The compositor maps it onto the monitor the panel belongs
//! to: the one the system assigned it (the udev `WL_OUTPUT` property), else the monitor whose physical size matches
//! the panel's, else the focused monitor. A finger keeps the surface it went down on until it lifts.

use std::collections::HashMap;
use std::time::Duration;

use smithay::backend::input::{
    AbsolutePositionEvent, ButtonState, Device as _, Event as _, InputBackend, InputTime, TouchEvent as _, TouchSlot,
};
use smithay::input::pointer::{
    ButtonEvent, GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent, MotionEvent as PointerMotion,
};
use smithay::input::touch::{DownEvent, MotionEvent, UpEvent};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER};

use crate::backend::later;
use crate::state::NeoDeskComp;

/// The largest relative difference in width or height at which a touch panel and a monitor count as one screen.
const SIZE_MATCH_TOLERANCE: f64 = 0.15;
/// Edge zone width in logical pixels for screen-edge touchscreen swipes.
const EDGE_MARGIN_PX: f64 = 28.0;
/// Minimum travel in logical pixels to trigger an edge or 3-finger swipe.
const SWIPE_THRESHOLD_PX: f64 = 64.0;
/// Maximum drift in logical pixels while holding a finger for a long-press right-click.
const LONG_PRESS_DRIFT_PX: f64 = 12.0;
/// Hold duration required for a touch long-press to synthesize a right-click (`BTN_RIGHT`).
const LONG_PRESS_DELAY: Duration = Duration::from_millis(550);
/// Minimum proportional distance change before a 2-finger touch begins emitting a pinch gesture.
const PINCH_START_DELTA: f64 = 0.12;
/// Linux evdev right mouse button (`BTN_RIGHT`).
const BTN_RIGHT: u32 = 0x111;

/// High-level OS gesture recognised from raw touchscreen fingers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    /// Wake/toggle the NeoDesk Dock (bottom-edge swipe up or 3-finger swipe down).
    Dock,
    /// Open/toggle Workspace Overview (top-edge swipe down or 3-finger swipe up).
    Overview,
    /// Step active workspace on the touched monitor (`-1` = previous, `+1` = next).
    WorkspaceStep(i32),
}

/// Pure pinch state transition emitted by [`TouchGestureTracker`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PinchTransition {
    /// Two fingers crossed the pinch activation threshold.
    Begin,
    /// Ongoing two-finger scale/centroid update.
    Update {
        /// Multiplicative scale relative to initial 2-finger distance.
        scale: f64,
        /// Centroid displacement since the previous update.
        delta: Point<f64, Logical>,
    },
    /// Pinch finished (one or both fingers lifted or cancelled).
    End {
        /// True when aborted rather than cleanly released.
        cancelled: bool,
    },
}

#[derive(Debug, Clone, Copy)]
struct FingerTrack {
    start: Point<f64, Logical>,
    current: Point<f64, Logical>,
}

#[derive(Debug, Clone, Copy)]
struct ActivePinch {
    start_dist: f64,
    last_center: Point<f64, Logical>,
    active: bool,
}

/// Stateful per-compositor tracker recognising touchscreen edge swipes, 3-finger swipes,
/// 2-finger pinch-zoom, and single-finger long-press right-click.
#[derive(Debug, Default)]
pub struct TouchGestureTracker {
    fingers: HashMap<TouchSlot, FingerTrack>,
    output_geo: Option<Rectangle<f64, Logical>>,
    /// Generation bumped on every new touch sequence or cancellation to invalidate old long-press timers.
    long_press_gen: u64,
    long_press_slot: Option<TouchSlot>,
    long_press_fired: bool,
    swipe_triggered: bool,
    pinch: Option<ActivePinch>,
}

impl TouchGestureTracker {
    /// Record a finger down on `output_geo`. Returns `Some(gen)` if a long-press timer should be armed.
    pub fn on_down(
        &mut self,
        slot: TouchSlot,
        location: Point<f64, Logical>,
        output_geo: Rectangle<f64, Logical>,
    ) -> Option<u64> {
        if self.fingers.is_empty() {
            self.output_geo = Some(output_geo);
            self.swipe_triggered = false;
            self.long_press_fired = false;
            self.pinch = None;
        }
        self.fingers.insert(slot, FingerTrack { start: location, current: location });
        self.long_press_gen = self.long_press_gen.wrapping_add(1);

        if self.fingers.len() == 1 {
            self.long_press_slot = Some(slot);
            return Some(self.long_press_gen);
        }
        // Multiple fingers cancel any pending single-finger long-press.
        self.long_press_slot = None;
        if self.fingers.len() == 2 {
            let (dist, center) = two_finger_metrics(&self.fingers);
            if dist > 8.0 {
                self.pinch = Some(ActivePinch { start_dist: dist, last_center: center, active: false });
            }
        } else {
            self.pinch = None;
        }
        None
    }

    /// Update finger position; returns any recognised OS swipe action and/or pinch transition.
    pub fn on_motion(
        &mut self,
        slot: TouchSlot,
        location: Point<f64, Logical>,
    ) -> (Option<TouchAction>, Option<PinchTransition>) {
        if let Some(track) = self.fingers.get_mut(&slot) {
            track.current = location;
            if self.long_press_slot == Some(slot)
                && (track.current.x - track.start.x).hypot(track.current.y - track.start.y) > LONG_PRESS_DRIFT_PX
            {
                self.long_press_slot = None;
                self.long_press_gen = self.long_press_gen.wrapping_add(1);
            }
        }

        if self.swipe_triggered {
            return (None, None);
        }

        // 1. Single-finger edge swipes (bottom -> Dock, top -> Overview, left/right edge -> Workspace)
        if self.fingers.len() == 1
            && let (Some(track), Some(geo)) = (self.fingers.values().next(), self.output_geo)
        {
            let dx = track.current.x - track.start.x;
            let dy = track.current.y - track.start.y;
            let from_bottom = track.start.y >= geo.loc.y + geo.size.h - EDGE_MARGIN_PX;
            let from_top = track.start.y <= geo.loc.y + EDGE_MARGIN_PX;
            let from_left = track.start.x <= geo.loc.x + EDGE_MARGIN_PX;
            let from_right = track.start.x >= geo.loc.x + geo.size.w - EDGE_MARGIN_PX;

            let action = if from_bottom && dy <= -SWIPE_THRESHOLD_PX && dy.abs() > dx.abs() {
                Some(TouchAction::Dock)
            } else if from_top && dy >= SWIPE_THRESHOLD_PX && dy.abs() > dx.abs() {
                Some(TouchAction::Overview)
            } else if from_left && dx >= SWIPE_THRESHOLD_PX && dx.abs() > dy.abs() {
                Some(TouchAction::WorkspaceStep(-1))
            } else if from_right && dx <= -SWIPE_THRESHOLD_PX && dx.abs() > dy.abs() {
                Some(TouchAction::WorkspaceStep(1))
            } else {
                None
            };
            if action.is_some() {
                self.swipe_triggered = true;
                self.long_press_slot = None;
                return (action, None);
            }
        }

        // 2. Three-finger touchscreen swipes (horizontal = workspaces, up = overview, down = dock)
        if self.fingers.len() >= 3 {
            let count = f64::from(u32::try_from(self.fingers.len()).unwrap_or(3));
            let mean_x = self.fingers.values().map(|f| f.current.x - f.start.x).sum::<f64>() / count;
            let mean_y = self.fingers.values().map(|f| f.current.y - f.start.y).sum::<f64>() / count;
            let action = if mean_x.abs() >= SWIPE_THRESHOLD_PX && mean_x.abs() > mean_y.abs() {
                Some(TouchAction::WorkspaceStep(if mean_x < 0.0 { 1 } else { -1 }))
            } else if mean_y <= -SWIPE_THRESHOLD_PX && mean_y.abs() > mean_x.abs() {
                Some(TouchAction::Overview)
            } else if mean_y >= SWIPE_THRESHOLD_PX && mean_y.abs() > mean_x.abs() {
                Some(TouchAction::Dock)
            } else {
                None
            };
            if action.is_some() {
                self.swipe_triggered = true;
                return (action, None);
            }
        }

        // 3. Two-finger pinch zoom
        if self.fingers.len() == 2
            && let Some(pinch) = self.pinch.as_mut()
        {
            let (dist, center) = two_finger_metrics(&self.fingers);
            let scale = (dist / pinch.start_dist).clamp(0.1, 10.0);
            let delta = center - pinch.last_center;
            pinch.last_center = center;
            if pinch.active {
                return (None, Some(PinchTransition::Update { scale, delta }));
            }
            if (scale - 1.0).abs() >= PINCH_START_DELTA {
                pinch.active = true;
                return (None, Some(PinchTransition::Begin));
            }
        }

        (None, None)
    }

    /// Check if long-press timer `press_gen` is still valid; if so, marks long-press fired and returns finger location.
    pub fn fire_long_press(&mut self, press_gen: u64) -> Option<Point<f64, Logical>> {
        if self.long_press_gen != press_gen || self.long_press_fired || self.fingers.len() != 1 {
            return None;
        }
        let slot = self.long_press_slot?;
        let track = self.fingers.get(&slot)?;
        if (track.current.x - track.start.x).hypot(track.current.y - track.start.y) > LONG_PRESS_DRIFT_PX {
            return None;
        }
        self.long_press_fired = true;
        self.long_press_slot = None;
        Some(track.current)
    }

    /// Record a finger lift; returns `Some(PinchTransition::End)` if a 2-finger pinch was active.
    pub fn on_up(&mut self, slot: TouchSlot) -> Option<PinchTransition> {
        self.fingers.remove(&slot);
        if self.long_press_slot == Some(slot) {
            self.long_press_slot = None;
            self.long_press_gen = self.long_press_gen.wrapping_add(1);
        }
        let mut pinch_end = None;
        if self.fingers.len() < 2
            && let Some(p) = self.pinch.take()
            && p.active
        {
            pinch_end = Some(PinchTransition::End { cancelled: false });
        }
        if self.fingers.is_empty() {
            self.output_geo = None;
            self.swipe_triggered = false;
            self.long_press_fired = false;
        }
        pinch_end
    }

    /// Every finger that is down, and where it is.
    fn fingers(&self) -> Vec<(TouchSlot, Point<f64, Logical>)> {
        self.fingers.iter().map(|(slot, track)| (*slot, track.current)).collect()
    }

    /// Cancel all active touch gesture tracking.
    pub fn on_cancel(&mut self) -> Option<PinchTransition> {
        self.fingers.clear();
        self.output_geo = None;
        self.long_press_slot = None;
        self.long_press_fired = false;
        self.swipe_triggered = false;
        self.long_press_gen = self.long_press_gen.wrapping_add(1);
        self.pinch.take().filter(|p| p.active).map(|_| PinchTransition::End { cancelled: true })
    }
}

fn two_finger_metrics(fingers: &HashMap<TouchSlot, FingerTrack>) -> (f64, Point<f64, Logical>) {
    let mut iter = fingers.values();
    let Some(a) = iter.next() else {
        return (0.0, Point::from((0.0, 0.0)));
    };
    let Some(b) = iter.next() else {
        return (0.0, a.current);
    };
    let dist = (a.current.x - b.current.x).hypot(a.current.y - b.current.y);
    let center = Point::from((f64::midpoint(a.current.x, b.current.x), f64::midpoint(a.current.y, b.current.y)));
    (dist, center)
}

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

/// Where a touch event lands in global logical coordinates, paired with its monitor geometry.
fn position_and_geo<B: InputBackend, E: AbsolutePositionEvent<B>>(
    state: &NeoDeskComp,
    event: &E,
) -> Option<(Point<f64, Logical>, Rectangle<f64, Logical>)> {
    let output = state.touch_output(&event.device().id())?;
    let geo = state.space.output_geometry(&output)?;
    Some((geo.loc.to_f64() + event.position_transformed(geo.size), geo.to_f64()))
}

fn execute_touch_action(state: &mut NeoDeskComp, action: TouchAction) {
    if state.is_locked() {
        return;
    }
    match action {
        TouchAction::Dock => state.spawn_action("neodesk dock toggle"),
        TouchAction::Overview => state.spawn_action("neodesk overview"),
        TouchAction::WorkspaceStep(delta) => state.step_workspace(delta),
    }
}

fn emit_pinch_transition(state: &mut NeoDeskComp, transition: PinchTransition, time: InputTime) {
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };
    let serial = SERIAL_COUNTER.next_serial();
    match transition {
        PinchTransition::Begin => {
            pointer.gesture_pinch_begin(state, &GesturePinchBeginEvent { serial, time, fingers: 2 });
        }
        PinchTransition::Update { scale, delta } => {
            pointer.gesture_pinch_update(state, &GesturePinchUpdateEvent { time, delta, scale, rotation: 0.0 });
        }
        PinchTransition::End { cancelled } => {
            pointer.gesture_pinch_end(state, &GesturePinchEndEvent { serial, time, cancelled });
        }
    }
}

/// Take the fingers that are down away from the apps: an app that has one hears that its touch is canceled, and nothing
/// more of it.
fn cancel_in_apps(state: &mut NeoDeskComp) {
    state.touch_slots.clear();
    let Some(touch) = state.seat.get_touch() else {
        return;
    };
    // smithay leaves out a finger that did nothing since the last frame, so each one moves to where it already is.
    let time = u32::try_from(state.start_time.elapsed().as_millis()).unwrap_or(0);
    for (slot, location) in state.touch_gestures.fingers() {
        touch.motion(state, None, &MotionEvent { slot, location, time });
    }
    touch.cancel(state);
}

fn synthesize_right_click(state: &mut NeoDeskComp, location: Point<f64, Logical>) {
    if state.is_locked() {
        return;
    }
    cancel_in_apps(state);
    state.pointer_location = location;
    state.sync_cursor_surface_output();
    let under = crate::backend::surface_under(state, location);
    let time = InputTime::now();
    if let Some(pointer) = state.seat.get_pointer() {
        let serial_move = SERIAL_COUNTER.next_serial();
        pointer.motion(state, under, &PointerMotion { location, serial: serial_move, time });
        pointer.frame(state);
        let serial_press = SERIAL_COUNTER.next_serial();
        pointer
            .button(state, &ButtonEvent { button: BTN_RIGHT, state: ButtonState::Pressed, serial: serial_press, time });
        pointer.frame(state);
        let serial_release = SERIAL_COUNTER.next_serial();
        pointer.button(
            state,
            &ButtonEvent {
                button: BTN_RIGHT,
                state: ButtonState::Released,
                serial: serial_release,
                time: later(time, Duration::from_millis(1)),
            },
        );
        pointer.frame(state);
    }
    state.needs_redraw = true;
}

/// A finger touched down: the first finger focuses the monitor and window under it, as a click does; every finger
/// goes to the surface under it.
pub(crate) fn down<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TouchDownEvent) {
    let Some((location, geo)) = position_and_geo::<B, _>(state, event) else {
        return;
    };
    state.last_input_was_touch = true;
    let slot = event.slot();
    if state.touch_slots.is_empty() {
        crate::handlers::focus_at(state, location);
    }
    state.touch_slots.insert(slot);
    if let Some(press_gen) = state.touch_gestures.on_down(slot, location, geo)
        && state.input_prefs.touch_long_press_right_click
    {
        let _ = state.loop_handle.insert_source(Timer::from_duration(LONG_PRESS_DELAY), move |_, &mut (), comp| {
            if comp.input_prefs.touch_long_press_right_click
                && let Some(pos) = comp.touch_gestures.fire_long_press(press_gen)
            {
                synthesize_right_click(comp, pos);
            }
            TimeoutAction::Drop
        });
    }
    let under = crate::backend::surface_under(state, location);
    if let Some(touch) = state.seat.get_touch() {
        let serial = SERIAL_COUNTER.next_serial();
        touch.down(state, under, &DownEvent { slot, location, serial, time: event.time() });
    }
    state.sync_touch_osk();
    state.needs_redraw = true;
}

/// A finger moved; it stays with the surface it went down on.
pub(crate) fn motion<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TouchMotionEvent) {
    let Some((location, _)) = position_and_geo::<B, _>(state, event) else {
        return;
    };
    let (action, pinch) = state.touch_gestures.on_motion(event.slot(), location);
    if state.input_prefs.touch_gestures_enabled
        && let Some(act) = action
    {
        cancel_in_apps(state);
        execute_touch_action(state, act);
        state.needs_redraw = true;
        return;
    }
    if state.input_prefs.touch_gestures_enabled
        && let Some(transition) = pinch
    {
        emit_pinch_transition(state, transition, event.time());
    }
    if let Some((_, place)) = state
        .drag_picture
        .as_mut()
        .and_then(|picture| picture.finger.as_mut())
        .filter(|(slot, _)| *slot == event.slot())
    {
        *place = location;
        state.sync_cursor_surface_output();
    }
    let under = crate::backend::surface_under(state, location);
    if let Some(touch) = state.seat.get_touch() {
        touch.motion(state, under, &MotionEvent { slot: event.slot(), location, time: event.time() });
    }
    state.needs_redraw = true;
}

/// A finger lifted.
pub(crate) fn up<B: InputBackend>(state: &mut NeoDeskComp, event: &B::TouchUpEvent) {
    let slot = event.slot();
    state.touch_slots.remove(&slot);
    if let Some(transition) = state.touch_gestures.on_up(slot) {
        emit_pinch_transition(state, transition, event.time());
    }
    if let Some(touch) = state.seat.get_touch() {
        let serial = SERIAL_COUNTER.next_serial();
        touch.up(state, &UpEvent { slot, serial, time: event.time() });
    }
    state.sync_touch_osk();
}

/// The touch sequence was cancelled: every finger is gone.
pub(crate) fn cancel(state: &mut NeoDeskComp) {
    cancel_in_apps(state);
    if let Some(transition) = state.touch_gestures.on_cancel() {
        emit_pinch_transition(state, transition, InputTime::now());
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
    use std::sync::atomic::{AtomicBool, Ordering};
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
    use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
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
        fn time(&self) -> InputTime {
            InputTime::from_micros(0)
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
        type TabletPadButtonEvent = UnusedEvent;
        type TabletPadRingEvent = UnusedEvent;
        type TabletPadStripEvent = UnusedEvent;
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
        Canceled,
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
                wl_touch::Event::Cancel => Touched::Canceled,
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

    fn connect(stream: UnixStream) -> Result<(Client, EventQueue<Client>), String> {
        let conn = Connection::from_socket(stream).map_err(|e| e.to_string())?;
        let mut queue = conn.new_event_queue::<Client>();
        let _registry = conn.display().get_registry(&queue.handle(), ());
        let mut client = Client::default();
        queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
        if client.touch.is_none() {
            return Err("the seat offers no touch device".to_owned());
        }
        Ok((client, queue))
    }

    /// Map one 200x100 window.
    fn map_window(client: &mut Client, queue: &mut EventQueue<Client>) -> Result<(), String> {
        let qh = queue.handle();
        let surface = client.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
        let xdg = client.wm_base.as_ref().ok_or("no xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        toplevel.set_title("touch target".to_owned());
        surface.commit();
        queue.roundtrip(client).map_err(|e| e.to_string())?;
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
        client.surface = Some(surface);
        queue.roundtrip(client).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The client's side: map a window, say so, then collect touch events until a finger lifted and its frame closed.
    fn run_client(stream: UnixStream, mapped: &mpsc::Sender<()>) -> Result<Vec<Touched>, String> {
        let (mut client, mut queue) = connect(stream)?;
        map_window(&mut client, &mut queue)?;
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

    /// The client's side: map a window, say so, then collect touch events until `is_over`.
    fn run_touched_client(
        stream: UnixStream,
        mapped: &mpsc::Sender<()>,
        is_over: &AtomicBool,
    ) -> Result<Vec<Touched>, String> {
        let (mut client, mut queue) = connect(stream)?;
        map_window(&mut client, &mut queue)?;
        mapped.send(()).map_err(|e| e.to_string())?;
        loop {
            let is_last = is_over.load(Ordering::Acquire);
            queue.roundtrip(&mut client).map_err(|e| e.to_string())?;
            if is_last {
                return Ok(client.touched);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn an_app_hears_nothing_more_of_a_finger_that_the_compositor_took() -> Result<(), Box<dyn std::error::Error>> {
        let mut event_loop: EventLoop<'static, NeoDeskComp> = EventLoop::try_new()?;
        let mut display: Display<NeoDeskComp> = Display::new()?;
        let tmp = tempfile::tempdir()?;
        let mut state = NeoDeskComp::new(
            display.handle(),
            event_loop.handle(),
            event_loop.get_signal(),
            "wayland-cancel-test".to_owned(),
            tmp.path().join("comp.sock"),
            tmp.path().join("events.sock"),
        );
        state.input_prefs = crate::input_prefs::InputPreferences::default();
        state.add_output_with_phys("DP-1", "touch display", 1920, 1080, 60_000, 1.0, (344, 194));
        let (server_end, client_end) = UnixStream::pair()?;
        display.handle().insert_client(server_end, Arc::new(ClientState::default()))?;
        let (mapped_tx, mapped) = mpsc::channel();
        let is_over = Arc::new(AtomicBool::new(false));
        let app = std::thread::spawn({
            let is_over = Arc::clone(&is_over);
            move || run_touched_client(client_end, &mapped_tx, &is_over)
        });
        let mut run = |state: &mut NeoDeskComp, is_done: &dyn Fn(&NeoDeskComp) -> bool| {
            let deadline = Instant::now() + WAIT;
            while !is_done(state) {
                assert!(Instant::now() < deadline, "not done within {WAIT:?}");
                event_loop.dispatch(Duration::from_millis(1), state)?;
                display.dispatch_clients(state)?;
                display.flush_clients()?;
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        };
        // Each finger is at a fraction of the display, and each event has a frame of its own, as from a touchscreen.
        let touch = |state: &mut NeoDeskComp, slot, event: fn(Finger) -> InputEvent<TouchInput>, x| {
            let finger = |slot| Finger { panel: "event9", slot, x, y: 0.05 };
            crate::backend::dispatch_input::<TouchInput>(state, event(finger(slot)), |_| {});
            crate::backend::dispatch_input::<TouchInput>(state, InputEvent::TouchFrame { event: finger(slot) }, |_| {});
        };
        run(&mut state, &|_| mapped.try_recv().is_ok())?;

        // A long press becomes a right click.
        touch(&mut state, 0, |event| InputEvent::TouchDown { event }, 0.05);
        run(&mut state, &|state| state.touch_gestures.long_press_fired)?;
        touch(&mut state, 0, |event| InputEvent::TouchUp { event }, 0.05);
        // The touchscreen itself gives up, as when a palm lies on it.
        touch(&mut state, 0, |event| InputEvent::TouchDown { event }, 0.05);
        touch(&mut state, 0, |event| InputEvent::TouchCancel { event }, 0.05);
        // Three fingers go to the next workspace.
        let workspace = state.active_workspace.clone();
        for slot in 0..3 {
            touch(&mut state, slot, |event| InputEvent::TouchDown { event }, 0.08);
        }
        for slot in 0..3 {
            touch(&mut state, slot, |event| InputEvent::TouchMotion { event }, 0.02);
        }
        assert_ne!(state.active_workspace, workspace, "the fingers swiped");
        for slot in 0..3 {
            touch(&mut state, slot, |event| InputEvent::TouchUp { event }, 0.02);
        }
        is_over.store(true, Ordering::Release);
        run(&mut state, &|_| app.is_finished())?;

        let mut received = app.join().map_err(|_| "the app's thread panicked")??;
        received.retain(|event| !matches!(event, Touched::Frame | Touched::Motion { .. }));
        let is_as_expected = matches!(
            received.as_slice(),
            [
                Touched::Down { .. },
                Touched::Canceled,
                Touched::Down { .. },
                Touched::Canceled,
                Touched::Down { .. },
                Touched::Down { .. },
                Touched::Down { .. },
                Touched::Canceled,
            ]
        );
        assert!(is_as_expected, "canceled each time, and no finger lifted: {received:?}");
        Ok(())
    }

    #[test]
    fn touch_gesture_tracker_recognises_edge_swipes_three_finger_pinch_and_long_press() {
        let geo = Rectangle::new(Point::from((0.0, 0.0)), (1920.0, 1080.0).into());
        let s0 = TouchSlot::from(Some(0));
        let s1 = TouchSlot::from(Some(1));
        let s2 = TouchSlot::from(Some(2));

        // 1. Bottom-edge swipe up -> Dock
        let mut t = TouchGestureTracker::default();
        assert!(t.on_down(s0, Point::from((960.0, 1070.0)), geo).is_some());
        let (act, _) = t.on_motion(s0, Point::from((960.0, 990.0)));
        assert_eq!(act, Some(TouchAction::Dock));
        assert!(t.on_up(s0).is_none());

        // 2. Top-edge swipe down -> Overview
        assert!(t.on_down(s0, Point::from((960.0, 8.0)), geo).is_some());
        let (act, _) = t.on_motion(s0, Point::from((960.0, 95.0)));
        assert_eq!(act, Some(TouchAction::Overview));
        assert!(t.on_up(s0).is_none());

        // 3. Three-finger horizontal swipe left -> next workspace (+1)
        t.on_down(s0, Point::from((600.0, 500.0)), geo);
        t.on_down(s1, Point::from((650.0, 500.0)), geo);
        t.on_down(s2, Point::from((700.0, 500.0)), geo);
        t.on_motion(s0, Point::from((520.0, 500.0)));
        t.on_motion(s1, Point::from((570.0, 500.0)));
        let (act, _) = t.on_motion(s2, Point::from((620.0, 500.0)));
        assert_eq!(act, Some(TouchAction::WorkspaceStep(1)));
        t.on_up(s0);
        t.on_up(s1);
        t.on_up(s2);

        // 4. Two-finger pinch zoom -> Begin -> Update(scale > 1.2) -> End
        t.on_down(s0, Point::from((500.0, 500.0)), geo);
        t.on_down(s1, Point::from((600.0, 500.0)), geo);
        let (_, pinch) = t.on_motion(s1, Point::from((630.0, 500.0)));
        assert_eq!(pinch, Some(PinchTransition::Begin));
        let (_, pinch2) = t.on_motion(s1, Point::from((660.0, 500.0)));
        assert!(matches!(pinch2, Some(PinchTransition::Update { scale, .. }) if scale > 1.5));
        assert_eq!(t.on_up(s1), Some(PinchTransition::End { cancelled: false }));
        assert!(t.on_up(s0).is_none());

        // 5. Long-press fires when stationary, but cancels if finger drifts > 12 px
        let g_ok = t.on_down(s0, Point::from((300.0, 300.0)), geo).unwrap();
        t.on_motion(s0, Point::from((303.0, 304.0)));
        assert_eq!(t.fire_long_press(g_ok), Some(Point::from((303.0, 304.0))));
        assert!(t.fire_long_press(g_ok).is_none(), "fires at most once");
        t.on_up(s0);

        let g_moved = t.on_down(s0, Point::from((300.0, 300.0)), geo).unwrap();
        t.on_motion(s0, Point::from((340.0, 300.0)));
        assert!(t.fire_long_press(g_moved).is_none(), "drift cancels long-press");
    }
}
