// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::print_stdout, clippy::print_stderr)] // a test tool: it answers its driver on standard output
//! The UI tests' taskbar stand-in: asks the compositor to minimise every window of one app (or the one with a title)
//! over wlr-foreign-toplevel-management (`set_minimized`), as a taskbar's minimise does, then prints `ok` (or what is
//! missing) and exits.
//!
//! `test_foreign_minimise APP_ID [TITLE]`

use std::process::ExitCode;

use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

const MANAGER_VERSION: u32 = 3;

#[derive(Default)]
struct State {
    manager: Option<ZwlrForeignToplevelManagerV1>,
    /// Each window: its handle, app id and title.
    toplevels: Vec<(ZwlrForeignToplevelHandleV1, String, String)>,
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
        if let wl_registry::Event::Global { name, interface, version } = event
            && interface == ZwlrForeignToplevelManagerV1::interface().name
        {
            state.manager = Some(registry.bind(name, version.min(MANAGER_VERSION), queue, ()));
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.toplevels.push((toplevel, String::new(), String::new()));
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.toplevels.iter_mut().find(|(h, _, _)| h == handle) else { return };
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => entry.1 = app_id,
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => entry.2 = title,
            _ => {}
        }
    }
}

fn main() -> ExitCode {
    let Some(app_id) = std::env::args().nth(1) else {
        eprintln!("usage: test_foreign_minimise APP_ID [TITLE]");
        return ExitCode::FAILURE;
    };
    let Ok(connection) = Connection::connect_to_env() else {
        println!("no compositor");
        return ExitCode::FAILURE;
    };
    let title = std::env::args().nth(2);
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut state = State::default();
    for _ in 0..2 {
        if queue.roundtrip(&mut state).is_err() {
            println!("the compositor went away");
            return ExitCode::FAILURE;
        }
    }
    if state.manager.is_none() {
        println!("no wlr-foreign-toplevel-management");
        return ExitCode::FAILURE;
    }
    let mut asked = 0;
    for (toplevel, id, named) in &state.toplevels {
        if *id == app_id && title.as_ref().is_none_or(|t| t == named) {
            toplevel.set_minimized();
            asked += 1;
        }
    }
    if asked == 0 || queue.roundtrip(&mut state).is_err() {
        println!("no window of {app_id}");
        return ExitCode::FAILURE;
    }
    println!("ok");
    ExitCode::SUCCESS
}
