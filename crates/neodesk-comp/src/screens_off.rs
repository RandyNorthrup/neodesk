// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Screens that are turned off, and the input that lights them again.
//!
//! A program turns screens off with `zwlr_output_power_v1`, NeoDesk's idle manager for example. When none is lit any
//! more, the next key, click, touch, or movement lights them all. Nobody can see what a key or a click would do then,
//! so no app gets it: it is only there to wake the screens. A screen that is off while another one is lit stays off
//! until a program turns it on.

use smithay::backend::input::{
    ButtonState, InputBackend, InputEvent, KeyState, KeyboardKeyEvent as _, Keycode, PointerButtonEvent as _,
    TouchEvent as _, TouchSlot,
};
use smithay::output::Output;

use crate::state::NeoDeskComp;

/// How far a key's X11 code is above its Linux code.
const X11_KEYCODE_OFFSET: u32 = 8;
/// Keys that are meant for the PC and not for an app (Linux codes): sound, playback, brightness, microphone, sleep,
/// and power. They light the screens and do their work too, as music can play while the screens are off.
const KEYS_FOR_THE_PC: [u32; 14] = [113, 114, 115, 116, 142, 163, 164, 165, 166, 200, 201, 224, 225, 248];

/// What can be held down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Held {
    /// A key.
    Key(Keycode),
    /// A mouse button (Linux code).
    Button(u32),
    /// A finger on a touchscreen.
    Finger(TouchSlot),
    /// Fingers on a touchpad.
    Gesture,
}

/// What an input event says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Pressed, or put down.
    Begins,
    /// Moved.
    GoesOn,
    /// Let go.
    Ends,
}

impl From<ButtonState> for Step {
    fn from(state: ButtonState) -> Self {
        match state {
            ButtonState::Pressed => Self::Begins,
            ButtonState::Released => Self::Ends,
        }
    }
}

impl From<KeyState> for Step {
    fn from(state: KeyState) -> Self {
        match state {
            KeyState::Pressed => Self::Begins,
            KeyState::Released => Self::Ends,
        }
    }
}

/// What `event` holds down or lets go (`None`: nothing, as with a movement of the mouse).
fn held_by<B: InputBackend>(event: &InputEvent<B>) -> Option<(Held, Step)> {
    match event {
        InputEvent::Keyboard { event } => Some((Held::Key(event.key_code()), event.state().into())),
        InputEvent::PointerButton { event } => Some((Held::Button(event.button_code()), event.state().into())),
        InputEvent::TouchDown { event } => Some((Held::Finger(event.slot()), Step::Begins)),
        InputEvent::TouchMotion { event } => Some((Held::Finger(event.slot()), Step::GoesOn)),
        InputEvent::TouchUp { event } => Some((Held::Finger(event.slot()), Step::Ends)),
        InputEvent::GestureSwipeBegin { .. }
        | InputEvent::GesturePinchBegin { .. }
        | InputEvent::GestureHoldBegin { .. } => Some((Held::Gesture, Step::Begins)),
        InputEvent::GestureSwipeUpdate { .. } | InputEvent::GesturePinchUpdate { .. } => {
            Some((Held::Gesture, Step::GoesOn))
        }
        InputEvent::GestureSwipeEnd { .. } | InputEvent::GesturePinchEnd { .. } | InputEvent::GestureHoldEnd { .. } => {
            Some((Held::Gesture, Step::Ends))
        }
        _ => None,
    }
}

/// Whether somebody did something. A monitor that goes to sleep can take the USB devices behind it along, and that
/// must not light it again.
fn is_from_the_user<B: InputBackend>(event: &InputEvent<B>) -> bool {
    !matches!(
        event,
        InputEvent::DeviceAdded { .. }
            | InputEvent::DeviceRemoved { .. }
            | InputEvent::SwitchToggle { .. }
            | InputEvent::Special(_)
    )
}

impl NeoDeskComp {
    /// Turn the screen `name` on or off, as a program asked.
    pub(crate) fn set_screen_power(&mut self, name: &str, on: bool) {
        self.protocols.set_output_power(name, on);
        self.screens_asleep =
            !self.outputs.is_empty() && self.outputs.iter().all(|o| self.protocols.is_output_powered_off(&o.name()));
        self.needs_redraw = true;
    }

    /// Light the screens if none is lit. Returns whether that was so.
    pub(crate) fn wake_screens(&mut self) -> bool {
        if !std::mem::take(&mut self.screens_asleep) {
            return false;
        }
        for name in self.outputs.iter().map(Output::name) {
            self.protocols.set_output_power(&name, true);
        }
        self.needs_redraw = true;
        true
    }

    /// Input from a device: the idle times start again, and screens that are off light up. Returns whether that is
    /// all it does, and no app gets to know of it.
    pub(crate) fn only_wakes<B: InputBackend>(&mut self, event: &InputEvent<B>) -> bool {
        if !is_from_the_user(event) {
            return false;
        }
        if let Some((what, step)) = held_by(event) {
            return self.only_wakes_with(what, step);
        }
        self.restart_idle_times();
        self.wake_screens() && matches!(event, InputEvent::PointerAxis { .. })
    }

    /// The same for one thing that is pressed, moved, or let go.
    pub(crate) fn only_wakes_with(&mut self, what: Held, step: Step) -> bool {
        self.restart_idle_times();
        match step {
            Step::Begins => {
                let woke = self.wake_screens();
                let for_the_pc = matches!(what, Held::Key(key)
                    if KEYS_FOR_THE_PC.iter().any(|code| code + X11_KEYCODE_OFFSET == key.raw()));
                if woke && !for_the_pc {
                    self.woke_with.insert(what);
                    return true;
                }
                self.woke_with.remove(&what); // its end got lost, with the device for example
                false
            }
            Step::GoesOn => self.woke_with.contains(&what),
            Step::Ends => self.woke_with.remove(&what),
        }
    }
}
