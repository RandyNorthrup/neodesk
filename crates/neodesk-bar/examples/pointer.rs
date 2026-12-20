// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A virtual pointer in the test's headless Sway, for the UI tests only (never installed): the headless compositor
//! has no input device, so the tests move and click through `zwlr_virtual_pointer_v1`, as a person's mouse would.
//!
//! Reads lines on standard input and answers each with `ok` once the compositor has it:
//!
//! ```text
//! move <x> <y> <width> <height>    the pointer to (x, y) of a layout <width> x <height> pixels
//! press <1|2|3> | release <1|2|3>  the left, middle or right button
//! scroll <steps>                   the wheel, down for positive steps
//! ```

use std::io::{BufRead, Write};
use std::time::Instant;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_pointer::{Axis, ButtonState};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

const BUTTONS: [(u32, u32); 3] = [(1, 0x110), (2, 0x112), (3, 0x111)]; // BTN_LEFT, BTN_MIDDLE, BTN_RIGHT
const WHEEL_STEP: f64 = 15.0;

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: <ZwlrVirtualPointerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let handle = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=7, ())?;
    let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&handle, 1..=2, ())?;
    let pointer = manager.create_virtual_pointer(Some(&seat), &handle, ());
    let mut state = State;
    queue.roundtrip(&mut state)?;
    let started = Instant::now();
    let mut out = std::io::stdout().lock();
    writeln!(out, "ready")?;
    out.flush()?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let words: Vec<&str> = line.split_whitespace().collect();
        let time = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        let number = |i: usize| words.get(i).and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0);
        let button = |i: usize| {
            let wanted = words.get(i).and_then(|w| w.parse::<u32>().ok()).unwrap_or(1);
            BUTTONS.iter().find(|(b, _)| *b == wanted).map_or(BUTTONS[0].1, |(_, code)| *code)
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped into range first
        match words.first().copied() {
            Some("move") => {
                pointer.motion_absolute(time, number(1) as u32, number(2) as u32, number(3) as u32, number(4) as u32);
            }
            Some("press") => pointer.button(time, button(1), ButtonState::Pressed),
            Some("release") => pointer.button(time, button(1), ButtonState::Released),
            Some("scroll") => {
                let steps = number(1);
                pointer.axis_discrete(time, Axis::VerticalScroll, steps * WHEEL_STEP, steps as i32);
            }
            _ => {}
        }
        pointer.frame();
        queue.roundtrip(&mut state)?;
        writeln!(out, "ok")?;
        out.flush()?;
    }
    Ok(())
}
