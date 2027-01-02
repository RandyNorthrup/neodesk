// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The X server of the session, `Xwayland`, which runs only while programs need it.
//!
//! Most sessions never see an X11 program, and `Xwayland` takes about 50 MiB. So `NeoDesk` listens at the address
//! itself. The first program that connects starts the server, which then finds that connection in the queue of its
//! sockets. When only `NeoDesk` is left, the server ends. After that, and after a crash, the next program starts another.

use std::error::Error;
use std::fmt::Write as _;
use std::io;
use std::os::fd::AsRawFd as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::ping::{Ping, make_ping};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};
use smithay::reexports::rustix::io::dup;
use smithay::reexports::rustix::pipe::{PipeFlags, pipe_with};
use smithay::reexports::rustix::process::{Signal, pidfd_send_signal};
use smithay::reexports::x11rb::protocol::res::{Client as X11Client, ClientIdMask, ClientIdSpec, ConnectionExt as _};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::wayland::compositor::CompositorClientState;
use smithay::wayland::selection::SelectionTarget;
use smithay::xwayland::xwm::XwmId;
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandClientData, XWaylandEvent};

use crate::state::NeoDeskComp;
use crate::x11_active::ActiveForX11;
use crate::x11_address::X11Address;
use crate::x11_tray::X11TrayHost;

/// How often a running server is asked who is connected.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// It ends once nobody was there this many times in a row: a program that starts another one often ends before the
/// other one connects.
const LOOKS: u32 = 3;
/// Where the display numbers begin that no program is told.
const UNKNOWN_NUMBERS: u32 = 1000;

/// What belongs to X11 and outlives each server.
#[derive(Debug, Default)]
pub struct X11 {
    address: Option<X11Address>,
    /// The sockets, while `NeoDesk` itself waits for a program.
    waiting: Vec<RegistrationToken>,
    server: Option<Server>,
    /// What native programs have copied and selected, for a server that starts later.
    offers: [Option<Vec<String>>; 2],
}

/// One run of `Xwayland`.
#[derive(Debug)]
struct Server {
    /// Smithay's side of it.
    source: RegistrationToken,
    /// Tells that only `NeoDesk` is connected.
    unused: Option<RegistrationToken>,
    /// It was told to end.
    dismissed: bool,
    /// The process is gone.
    ended: bool,
    /// It has served programs.
    ready: bool,
}

impl X11 {
    /// Keep what a native program offers, or that it no longer does.
    pub fn remember_offer(&mut self, selection: SelectionTarget, types: Option<Vec<String>>) {
        let [clipboard, primary] = &mut self.offers;
        *match selection {
            SelectionTarget::Clipboard => clipboard,
            SelectionTarget::Primary => primary,
        } = types;
    }
}

/// Let X11 programs run in this session: take an address, where the first of them starts the server. Without `Xwayland`
/// on this computer there is none, so programs see no `DISPLAY`.
pub fn offer(comp: &mut NeoDeskComp) {
    if neodesk_core::launching::is_installed("Xwayland")
        && let Err(err) = wait_for_programs(comp)
    {
        crate::problem_line(&format!("X11 programs can't run, because they have no address: {err}"));
    }
}

fn wait_for_programs(comp: &mut NeoDeskComp) -> Result<(), Box<dyn Error>> {
    let address = X11Address::claim(Path::new("/tmp"))?;
    for listener in address.listeners() {
        let source = Generic::new(listener.try_clone()?, Interest::READ, Mode::Level);
        let token = comp.loop_handle.insert_source(source, |_, _, comp| {
            start(comp);
            Ok(PostAction::Continue)
        })?;
        comp.x11.waiting.push(token);
    }
    comp.xwayland_display = Some(address.display());
    comp.x11.address = Some(address);
    Ok(())
}

/// A program has connected.
fn start(comp: &mut NeoDeskComp) {
    if comp.x11.server.is_some() {
        return;
    }
    match spawn(comp) {
        Ok(server) => {
            comp.x11.server = Some(server);
            // From here on the server answers at the sockets.
            for token in &comp.x11.waiting {
                let _ = comp.loop_handle.disable(token);
            }
        }
        Err(err) => {
            crate::problem_line(&format!("X11 programs can't run, because Xwayland did not start: {err}"));
            if let Some(address) = &comp.x11.address {
                address.refuse_waiting();
            }
        }
    }
}

fn spawn(comp: &mut NeoDeskComp) -> Result<Server, Box<dyn Error>> {
    let address = comp.x11.address.as_ref().ok_or("the session has no X11 address")?;
    // Nobody writes into this pipe. Only Xwayland has the other end, so it closes when Xwayland is gone, whatever the
    // reason and however early.
    let (life, held) = pipe_with(PipeFlags::CLOEXEC)?;
    // A duplicate stays open in a program that is started, other than what it was made from.
    let [by_file, by_name] = address.listeners();
    let (by_file, by_name, held_by_server) = (dup(by_file)?, dup(by_name)?, dup(&held)?);
    let arguments =
        [&by_file, &by_name].into_iter().flat_map(|fd| ["-listenfd".to_owned(), fd.as_raw_fd().to_string()]);
    // Smithay wants a display number for itself. No program hears of it, and it must not take one that others look for.
    let unknown = address.number() + UNKNOWN_NUMBERS;
    let (xwayland, client) = XWayland::spawn(
        &comp.display_handle,
        unknown,
        std::iter::empty::<(String, String)>(),
        arguments,
        false,
        Stdio::null(),
        Stdio::null(),
        |data| {
            data.insert_if_missing(CompositorClientState::default);
        },
    )?;
    drop((by_file, by_name, held_by_server, held));

    let source = comp.loop_handle.insert_source(xwayland, |event, (), comp| match event {
        XWaylandEvent::Ready { x11_socket, .. } => ready(comp, x11_socket),
        XWaylandEvent::Error => dismiss(comp),
    })?;
    let life = Generic::new(life, Interest::READ, Mode::Level);
    let watched = comp.loop_handle.insert_source(life, |_, _, comp| {
        if let Some(server) = &mut comp.x11.server {
            server.ended = true;
        }
        clean_up(comp);
        Ok(PostAction::Remove)
    });
    if let Err(err) = watched {
        comp.loop_handle.remove(source);
        return Err(err.into());
    }
    comp.xwayland_client = Some(client);
    comp.sync_xwayland_client_scale();
    Ok(Server { source, unused: None, dismissed: false, ended: false, ready: false })
}

/// The server is up. Everything in here belongs to this one server, and [`clean_up`] is the other half.
fn ready(comp: &mut NeoDeskComp, connection: UnixStream) {
    let (Some(client), Some(display)) = (comp.xwayland_client.clone(), comp.xwayland_display.clone()) else {
        return;
    };
    match X11Wm::start_wm(comp.loop_handle.clone(), &comp.display_handle.clone(), connection, client) {
        Ok(wm) => comp.xwm = Some(wm),
        Err(err) => {
            crate::problem_line(&format!("X11 programs can't run, because nobody can manage their windows: {err}"));
            dismiss(comp);
            return;
        }
    }
    comp.sync_xwayland_client_scale();
    if let Some(wm) = &mut comp.xwm {
        for (selection, types) in
            [SelectionTarget::Clipboard, SelectionTarget::Primary].into_iter().zip(&comp.x11.offers)
        {
            if let Some(types) = types {
                let _ = wm.new_selection(selection, Some(types.clone()));
            }
        }
        // The program that started the server is asking for all this already, but Smithay keeps it back until it has
        // another reason to write. The order of no windows is one.
        let _ = wm.update_stacking_order_upwards(std::iter::empty::<&X11Surface>());
    }
    let mut unused = None;
    match ActiveForX11::start(&display) {
        Ok(active) => {
            unused = tell_when_unused(comp, active.connection())
                .inspect_err(|err| crate::log_line(&format!("Xwayland stays until the session ends: {err}")))
                .ok();
            comp.x11_active = Some(active);
        }
        Err(err) => crate::log_line(&format!("X11 apps are not told of native windows: {err}")),
    }
    match X11TrayHost::start(&display) {
        Ok(tray) => {
            comp.x11_tray = Some(tray);
            comp.sync_xwayland_client_scale();
            comp.sync_x11_tray_work_areas();
        }
        Err(err) => crate::log_line(&format!("X11 programs have no place for their tray icons: {err}")),
    }
    comp.tell_x11_apps_who_is_active();
    if let Some(server) = &mut comp.x11.server {
        server.ready = true;
        server.unused = unused;
    }
    crate::log_line(&format!("XWayland ready on DISPLAY={display}"));
}

/// End the server. What follows happens once it is gone.
fn dismiss(comp: &mut NeoDeskComp) {
    let Some(server) = comp.x11.server.as_mut().filter(|server| !server.ended) else {
        return;
    };
    server.dismissed = true;
    let asked = comp
        .xwayland_client
        .as_ref()
        .and_then(|client| client.get_data::<XWaylandClientData>()?.pidfd())
        .is_some_and(|process| pidfd_send_signal(process, Signal::TERM).is_ok());
    if !asked {
        // Without its connection to NeoDesk it ends as well.
        comp.loop_handle.remove(server.source);
    }
}

/// The connection of the window manager has ended, and it has handled every event before that.
pub(crate) fn lost_windows(comp: &mut NeoDeskComp, wm: XwmId) {
    if comp.xwm.as_ref().is_some_and(|ours| ours.id() == wm) {
        comp.xwm = None;
        dismiss(comp);
        clean_up(comp);
    }
}

/// Once both the process and the window manager are gone: forget the server and wait for the next program.
fn clean_up(comp: &mut NeoDeskComp) {
    if comp.xwm.is_some() {
        return;
    }
    let Some(server) = comp.x11.server.take_if(|server| server.ended) else {
        return;
    };
    comp.loop_handle.remove(server.source);
    if let Some(unused) = server.unused {
        comp.loop_handle.remove(unused);
    }
    comp.x11_active = None;
    comp.x11_tray = None;
    comp.xwayland_client = None;
    comp.x11_cfg_repeat = None;
    comp.close_dead_x11_windows();
    for selection in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
        comp.clear_x11_selection(selection);
    }
    if !server.dismissed {
        let mut line = "Xwayland ended by itself, and the X11 programs with it".to_owned();
        if !server.ready {
            let _ = write!(line, ", before it was up");
        }
        crate::problem_line(&line);
    }
    if !server.ready
        && let Some(address) = &comp.x11.address
    {
        // They would only start it again, and it would fail again.
        address.refuse_waiting();
    }
    for token in &comp.x11.waiting {
        let _ = comp.loop_handle.enable(token);
    }
}

/// Watch for the time when only `NeoDesk` is connected, and end the server then.
fn tell_when_unused(comp: &NeoDeskComp, x11: Arc<RustConnection>) -> Result<RegistrationToken, Box<dyn Error>> {
    let (tell, told) = make_ping()?;
    let token = comp.loop_handle.insert_source(told, |(), (), comp| dismiss(comp))?;
    look_around(x11, tell).inspect_err(|_| comp.loop_handle.remove(token))?;
    Ok(token)
}

/// X11 has no event for a program that leaves, so ask now and then. In a thread: the compositor must not wait.
fn look_around(x11: Arc<RustConnection>, unused: Ping) -> io::Result<()> {
    thread::Builder::new().name("x11-unused".to_owned()).spawn(move || {
        let mut alone = 0;
        while alone < LOOKS {
            thread::sleep(LOOK_EVERY);
            match somebody_is_connected(&x11) {
                Ok(true) => alone = 0,
                Ok(false) => alone += 1,
                Err(_) => return, // the server is gone
            }
        }
        unused.ping();
    })?;
    Ok(())
}

fn somebody_is_connected(x11: &RustConnection) -> Result<bool, Box<dyn Error>> {
    let everybody = ClientIdSpec { client: 0, mask: ClientIdMask::LOCAL_CLIENT_PID };
    x11.res_query_version(1, 2)?.reply()?;
    let ids = x11.res_query_client_ids(&[everybody])?.reply()?.ids;
    let clients = x11.res_query_clients()?.reply()?.clients;
    let ids: Vec<(u32, u32)> = ids.iter().filter_map(|id| Some((id.spec.client, *id.value.first()?))).collect();
    Ok(has_others(&clients, &ids, std::process::id()))
}

/// Whether a program other than `own` is among `clients`, whose process ids are in `ids`. One without a process id counts
/// as another program. The X server itself is in the list as well, as number 0.
fn has_others(clients: &[X11Client], ids: &[(u32, u32)], own: u32) -> bool {
    let is_own = |client: &X11Client| {
        ids.iter().any(|&(id, process)| id & !client.resource_mask == client.resource_base && process == own)
    };
    clients.iter().any(|client| client.resource_base != 0 && !is_own(client))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_neodesk_itself_is_nobody() {
        const OWN: u32 = 500;
        let client = |number: u32| X11Client { resource_base: number << 21, resource_mask: 0x1f_ffff };
        let server = client(0);
        let (manager, active, program) = (client(1), client(2), client(3));
        let id = |client: X11Client, process: u32| (client.resource_base, process);

        let ours = [id(manager, OWN), id(active, OWN)];
        assert!(!has_others(&[server, manager, active], &ours, OWN));
        assert!(has_others(&[server, manager, active, program], &[ours[0], ours[1], id(program, 900)], OWN));
        assert!(has_others(&[server, manager, active, program], &ours, OWN), "its process is not known");
        assert!(!has_others(&[server], &[], OWN));
    }
}
