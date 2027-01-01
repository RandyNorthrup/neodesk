// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::print_stdout, clippy::panic)] // a test tool: it answers its driver on standard output
//! The UI tests' keyboard and pointer: one virtual keyboard (zwp-virtual-keyboard-v1) and one virtual pointer
//! (zwlr-virtual-pointer-v1) that stay for the whole session.
//!
//! The test compositor has no input devices, so without these no client gets pointer events at all. And each wtype run
//! was a new keyboard: the compositor moved the keyboard focus for it, which closed the surfaces that close when they
//! lose the keyboard (the launcher, All applications); a real keyboard never does that.
//!
//! It reads lines from standard input and answers each with `ok` once the compositor has taken it:
//! `key NAME` (`Escape`, `Return`, arrows, `Tab`, `BackSpace`, `Home`, `End`, `Page_Up`, `Page_Down`, `Delete`, `F1`-`F12`,
//! `Menu`, `LaunchA`, `1`-`3`, or one character of the US layout), the same with modifiers held: `ctrl NAME`,
//! `shift NAME`, `alt NAME`, `ctrl-shift NAME`, `ctrl-alt NAME`, `shift-alt NAME`, `super NAME`, `extent W H` (what `move`
//! positions are fractions of: the outputs' layout; the harness's output by default), `swipe N` (two fingers N
//! pixels sideways, right when positive),
//! `type TEXT`, `move X Y` (screen pixels), `press left|right`, `release left|right`, `scroll N` (N wheel notches, down
//! when positive). The keymap is the US layout,
//! compiled by `xkbcli`; the screen is taken to be `WIDTH`x`HEIGHT` (the harness's output).

use std::io::{BufRead, Write};
use std::os::fd::AsFd;
use std::process::Command;
use std::time::Instant;

use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

const XKB_V1: u32 = 1;
const SHIFT: u32 = 1;
const CTRL: u32 = 4;
const ALT: u32 = 8; // Mod1
const SUPER: u32 = 64; // Mod4
const PRESSED: u32 = 1;
const RELEASED: u32 = 0;
const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;
/// One wheel notch, in the axis units a mouse wheel sends.
const WHEEL_STEP: f64 = 15.0;
/// A touchpad swipe moves this many pixels a frame.
const SWIPE_STEP: u32 = 10;
const BUTTON_LEFT: u32 = 0x110;
const BUTTON_RIGHT: u32 = 0x111;

#[derive(Default)]
struct State {
    seat: Option<wl_seat::WlSeat>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    pointers: Option<ZwlrVirtualPointerManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event {
            match interface.as_str() {
                "wl_seat" => state.seat = Some(registry.bind(name, 1, queue, ())),
                "zwp_virtual_keyboard_manager_v1" => state.keyboards = Some(registry.bind(name, 1, queue, ())),
                "zwlr_virtual_pointer_manager_v1" => state.pointers = Some(registry.bind(name, 1, queue, ())),
                _ => {}
            }
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),*) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(
                _: &mut Self, _: &$proxy, _: <$proxy as wayland_client::Proxy>::Event, (): &(), _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignore_events!(
    wl_seat::WlSeat,
    ZwpVirtualKeyboardManagerV1,
    ZwpVirtualKeyboardV1,
    ZwlrVirtualPointerManagerV1,
    ZwlrVirtualPointerV1
);

/// The evdev code of a named key.
fn named(name: &str) -> Option<u32> {
    Some(match name {
        "Escape" => 1,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "BackSpace" => 14,
        "Tab" => 15,
        "grave" => 41,
        "Return" => 28,
        "space" => 57,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "F11" => 87,
        "F12" => 88,
        "Home" => 102,
        "Up" => 103,
        "Page_Up" => 104,
        "Left" => 105,
        "Right" => 106,
        "End" => 107,
        "Down" => 108,
        "Page_Down" => 109,
        "Delete" => 111,
        "LaunchA" => 120, // KEY_SCALE: XF86LaunchA, the Mission Control key
        "Menu" => 127,
        _ => return None,
    })
}

/// The evdev code of a character on the US layout, and whether it takes Shift.
fn character(c: char) -> Option<(u32, bool)> {
    const LETTERS: &str = "qwertyuiopasdfghjklzxcvbnm";
    const LETTER_CODES: [u32; 26] =
        [16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 30, 31, 32, 33, 34, 35, 36, 37, 38, 44, 45, 46, 47, 48, 49, 50];
    if let Some(i) = LETTERS.find(c.to_ascii_lowercase()) {
        return Some((LETTER_CODES[i], c.is_ascii_uppercase()));
    }
    Some(match c {
        '1'..='9' => (u32::from(c) - u32::from('1') + 2, false),
        '0' => (11, false),
        '-' => (12, false),
        '=' => (13, false),
        '.' => (52, false),
        '/' => (53, false),
        ',' => (51, false),
        ' ' => (57, false),
        '_' => (12, true),
        '+' => (13, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        '^' => (7, true),
        '%' => (6, true),
        '#' => (4, true),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '\\' => (43, false),
        _ => return None,
    })
}

/// A named key, or one character of the US layout (a letter with Ctrl: its code, the modifiers as asked).
fn key_code(name: &str) -> Option<u32> {
    named(name).or_else(|| {
        let mut chars = name.chars();
        chars.next().filter(|_| chars.next().is_none()).and_then(character).map(|(code, _)| code)
    })
}

/// The modifiers a key command holds (`ctrl`, `shift`, `alt` and their pairs, `super`; `key` none).
fn held(command: &str) -> u32 {
    match command {
        "ctrl" => CTRL,
        "shift" => SHIFT,
        "alt" => ALT,
        "ctrl-shift" => CTRL | SHIFT,
        "ctrl-alt" => CTRL | ALT,
        "shift-alt" => SHIFT | ALT,
        "super" => SUPER,
        _ => 0,
    }
}

fn button(name: &str) -> Option<u32> {
    match name {
        "left" => Some(BUTTON_LEFT),
        "right" => Some(BUTTON_RIGHT),
        _ => None,
    }
}

/// Two fingers `pixels` sideways on a touchpad (right when positive), in steps, then the fingers lift.
fn swipe(pointer: &ZwlrVirtualPointerV1, pixels: i32, now: &dyn Fn() -> u32) {
    for _ in 0..(pixels.unsigned_abs() / SWIPE_STEP) {
        pointer.axis_source(wl_pointer::AxisSource::Finger);
        pointer.axis(now(), wl_pointer::Axis::HorizontalScroll, f64::from(SWIPE_STEP) * f64::from(pixels.signum()));
        pointer.frame();
    }
    pointer.axis_source(wl_pointer::AxisSource::Finger);
    pointer.axis_stop(now(), wl_pointer::Axis::HorizontalScroll);
    pointer.frame();
}

fn dispatch(
    words: &[&str],
    keyboard: &ZwpVirtualKeyboardV1,
    pointer: &ZwlrVirtualPointerV1,
    extent: &mut (u32, u32),
    now: &dyn Fn() -> u32,
) -> bool {
    let press = |code: u32, modifiers: u32| {
        keyboard.modifiers(modifiers, 0, 0, 0);
        keyboard.key(now(), code, PRESSED);
        keyboard.key(now(), code, RELEASED);
        keyboard.modifiers(0, 0, 0, 0);
    };
    match words {
        ["key" | "ctrl" | "shift" | "alt" | "ctrl-shift" | "ctrl-alt" | "shift-alt" | "super", name] => key_code(name)
            .is_some_and(|code| {
                press(code, held(words[0]));
                true
            }),
        ["key-down" | "key-up", name] => key_code(name).is_some_and(|code| {
            let state = if words[0] == "key-down" { PRESSED } else { RELEASED };
            keyboard.key(now(), code, state);
            true
        }),
        ["type", rest @ ..] => rest.join(" ").chars().all(|c| {
            character(c).is_some_and(|(code, shift)| {
                press(code, if shift { SHIFT } else { 0 });
                true
            })
        }),
        ["move", x, y] => match (x.parse::<u32>(), y.parse::<u32>()) {
            (Ok(x), Ok(y)) => {
                let (width, height) = *extent;
                pointer.motion_absolute(now(), x.min(width - 1), y.min(height - 1), width, height);
                pointer.frame();
                true
            }
            _ => false,
        },
        ["extent", width, height] => match (width.parse::<u32>(), height.parse::<u32>()) {
            (Ok(width), Ok(height)) if width > 0 && height > 0 => {
                *extent = (width, height); // `move` positions are then fractions of this (outputs, scales)
                true
            }
            _ => false,
        },
        ["swipe", pixels] => pixels.parse::<i32>().is_ok_and(|pixels| {
            swipe(pointer, pixels, now);
            true
        }),
        ["scroll", steps] => steps.parse::<i32>().is_ok_and(|steps| {
            for _ in 0..steps.unsigned_abs() {
                pointer.axis_source(wl_pointer::AxisSource::Wheel);
                pointer.axis_discrete(
                    now(),
                    wl_pointer::Axis::VerticalScroll,
                    WHEEL_STEP * f64::from(steps.signum()),
                    steps.signum(),
                );
                pointer.frame();
            }
            true
        }),
        // a modifier held (for a drag: Shift moves, Ctrl copies, Alt links) until "hold none"
        ["hold", name] => {
            keyboard.modifiers(if *name == "none" { 0 } else { held(name) }, 0, 0, 0);
            true
        }
        ["press" | "release", name] => button(name).is_some_and(|code| {
            let state =
                if words[0] == "press" { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
            pointer.button(now(), code, state);
            pointer.frame();
            true
        }),
        _ => false,
    }
}

fn main() {
    let connection = Connection::connect_to_env().unwrap_or_else(|err| panic!("no Wayland display: {err}"));
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut state = State::default();
    queue.roundtrip(&mut state).unwrap_or_else(|err| panic!("{err}"));
    let (Some(seat), Some(keyboards), Some(pointers)) =
        (state.seat.clone(), state.keyboards.clone(), state.pointers.clone())
    else {
        panic!("the compositor offers no virtual keyboard or pointer");
    };
    let keymap =
        Command::new("xkbcli").args(["compile-keymap", "--layout", "us"]).output().unwrap_or_else(|e| panic!("{e}"));
    let mut text = keymap.stdout;
    text.push(0);
    let mut file = tempfile::tempfile().unwrap_or_else(|e| panic!("{e}"));
    file.write_all(&text).unwrap_or_else(|e| panic!("{e}"));
    let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
    keyboard.keymap(XKB_V1, file.as_fd(), u32::try_from(text.len()).unwrap_or(0));
    let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
    queue.roundtrip(&mut state).unwrap_or_else(|err| panic!("{err}"));
    let started = Instant::now();
    let now = || u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    println!("ready");
    let mut extent = (WIDTH, HEIGHT);
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let words: Vec<&str> = line.splitn(3, ' ').collect();
        let done = dispatch(&words, &keyboard, &pointer, &mut extent, &now);
        queue.roundtrip(&mut state).unwrap_or_else(|err| panic!("{err}"));
        println!("{}", if done { "ok" } else { "unknown" });
    }
}
