// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! End-to-end headless integration tests for `neodesk-comp`.
//!
//! Spawns a real `neodesk-comp --headless` binary in an isolated temporary directory and verifies:
//! - `0600` private IPC sockets, `Backend` trait operations, live event stream, and clean teardown;
//! - Live `shortcuts.toml` reload (valid + rejected malformed TOML);
//! - Real `xdg_shell` client mapping, native minimise/restore, workspace move, and polite close;
//! - Atomic `ext-session-lock-v1` resilience: if a lock client crashes without unlocking, the
//!   compositor keeps `locked = true` (zero desktop flash, zero crash screen).

use std::error::Error;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use neodesk_core::compositor::Backend;
use neodesk_core::compositor::neodesk::{Event, NeoDeskComp, Reply, Request};
use wayland_client::protocol::{wl_compositor, wl_output, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type TestResult = Result<(), Box<dyn Error>>;

struct CompGuard {
    child: Child,
}

impl Drop for CompGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_socket(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() && UnixStream::connect(path).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

fn spawn_headless(
    runtime: &Path,
    config_home: &Path,
    state_home: &Path,
    wayland_name: &str,
    scale: &str,
) -> Result<(CompGuard, PathBuf, PathBuf), Box<dyn Error>> {
    std::fs::create_dir_all(runtime)?;
    std::fs::create_dir_all(config_home)?;
    std::fs::create_dir_all(state_home)?;

    let control_sock = runtime.join("neodesk-comp.sock");
    let events_sock = runtime.join("neodesk-comp-events.sock");

    let child = Command::new(env!("CARGO_BIN_EXE_neodesk-comp"))
        .args([
            "--headless",
            "--width",
            "1280",
            "--height",
            "800",
            "--scale",
            scale,
            "--socket",
            wayland_name,
            "--ipc-socket",
            control_sock.to_str().ok_or("non-utf8 control socket path")?,
            "--events-socket",
            events_sock.to_str().ok_or("non-utf8 events socket path")?,
        ])
        .env("XDG_RUNTIME_DIR", runtime)
        .env("XDG_CONFIG_HOME", config_home)
        .env("XDG_STATE_HOME", state_home)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    assert!(wait_for_socket(&control_sock, Duration::from_secs(5)), "control socket ready");
    assert!(wait_for_socket(&events_sock, Duration::from_secs(5)), "events socket ready");
    Ok((CompGuard { child }, control_sock, events_sock))
}

#[test]
fn headless_compositor_serves_backend_events_shortcuts_and_cleans_up_sockets() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");

    let (mut guard, control_sock, events_sock) =
        spawn_headless(&runtime, &config_home, &state_home, "wayland-neodesk-ipc", "2")?;

    let ctrl_mode = std::fs::metadata(&control_sock)?.permissions().mode() & 0o777;
    let ev_mode = std::fs::metadata(&events_sock)?.permissions().mode() & 0o777;
    assert_eq!(ctrl_mode, 0o600, "control socket must be 0600");
    assert_eq!(ev_mode, 0o600, "events socket must be 0600");

    let client = NeoDeskComp::new(&control_sock);

    let pong = client.send(&Request::Ping)?;
    assert_eq!(
        pong,
        Reply::Pong {
            compositor: "neodesk-comp".to_owned(),
            protocol: 1,
            active_workspace: "1".to_owned(),
            locked: false,
        }
    );

    let monitors = client.monitors()?;
    assert_eq!(monitors.len(), 1);
    assert_eq!(monitors[0].name, "HEADLESS-1");
    assert_eq!(monitors[0].logical_size(), (640, 400));

    let ev_stream = UnixStream::connect(&events_sock)?;
    ev_stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut ev_reader = BufReader::new(ev_stream);

    client.switch_workspace("3").map_err(|e| format!("switch_workspace: {e}"))?;
    let mut line = String::new();
    ev_reader.read_line(&mut line).map_err(|e| format!("read_line event: {e}"))?;
    let decoded: Event = serde_json::from_str(&line)?;
    assert_eq!(decoded, Event::WorkspaceChanged { workspace: "3".to_owned() });
    line.clear();
    ev_reader.read_line(&mut line).map_err(|e| format!("read_line active_window event: {e}"))?;
    assert_eq!(
        serde_json::from_str::<Event>(&line)?,
        Event::ActiveWindowChanged { address: None, wm_class: None, title: None, pid: None }
    );

    assert_eq!(client.send(&Request::GameModeState)?, Reply::GameModeState { enabled: false, vrr_active: false });
    assert_eq!(client.send(&Request::SetGameMode { enabled: true })?, Reply::Ok);
    line.clear();
    ev_reader.read_line(&mut line).map_err(|e| format!("read_line game_mode event: {e}"))?;
    assert_eq!(serde_json::from_str::<Event>(&line)?, Event::GameModeChanged { enabled: true });
    assert_eq!(client.send(&Request::GameModeState)?, Reply::GameModeState { enabled: true, vrr_active: false });
    assert_eq!(client.send(&Request::SetGameMode { enabled: false })?, Reply::Ok);
    line.clear();
    ev_reader.read_line(&mut line)?;
    assert_eq!(serde_json::from_str::<Event>(&line)?, Event::GameModeChanged { enabled: false });

    let shortcuts_file = config_home.join("neodesk").join("shortcuts.toml");
    std::fs::create_dir_all(shortcuts_file.parent().ok_or("missing parent")?)?;
    std::fs::write(
        &shortcuts_file,
        "[[shortcut]]\nid = \"menu\"\nkeys = \"Super+Alt+M\"\naction = \"neodesk bar menubar toggle\"\n",
    )?;
    assert_eq!(client.send(&Request::ReloadShortcuts)?, Reply::Ok);

    std::fs::write(&shortcuts_file, "[[shortcut]]\nid = \"bad\"\nkeys = \"Hyper+Z\"\naction = \"true\"\n")?;
    assert!(matches!(client.send(&Request::ReloadShortcuts)?, Reply::Error { .. }));

    let missing_win = neodesk_core::compositor::Window {
        address: "0xdead".to_owned(),
        stable_id: String::new(),
        wm_class: String::new(),
        initial_class: String::new(),
        title: String::new(),
        workspace: "1".to_owned(),
    };
    assert!(client.focus_window(&missing_win).is_err());
    assert!(client.minimise_window(&missing_win).is_err());
    assert!(client.switch_workspace("   ").is_err());

    client.exit_session()?;
    let status = guard.child.wait()?;
    assert!(status.success(), "neodesk-comp exited cleanly: {status}");
    assert!(!control_sock.exists(), "control socket removed on exit");
    assert!(!events_sock.exists(), "events socket removed on exit");
    Ok(())
}

#[derive(Default)]
struct ProtoClient {
    compositor: Option<wl_compositor::WlCompositor>,
    output: Option<wl_output::WlOutput>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
    lock_mgr: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    configure_count: u32,
    close_count: u32,
    locked_count: u32,
    lock_surface_configure_count: u32,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ProtoClient {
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
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(5), qh, ())),
                "wl_output" => state.output = Some(registry.bind(name, version.min(4), qh, ())),
                "xdg_wm_base" => state.xdg_wm_base = Some(registry.bind(name, version.min(5), qh, ())),
                "ext_session_lock_manager_v1" => state.lock_mgr = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_output::WlOutput, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_output::WlOutput,
        _: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        s: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            s.ack_configure(serial);
            state.configure_count += 1;
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, xdg_toplevel::Event::Close) {
            state.close_count += 1;
        }
    }
}
impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        _: ext_session_lock_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Locked) {
            state.locked_count += 1;
        }
    }
}
impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        ls: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, .. } = event {
            ls.ack_configure(serial);
            state.lock_surface_configure_count += 1;
        }
    }
}

#[test]
fn xdg_toplevel_maps_minimises_restores_moves_and_receives_close() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-xdg";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let xdg_surf = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_app_id("org.neodesk.TestClient".to_owned());
    toplevel.set_title("NeoDesk Test Window".to_owned());
    surface.commit();
    queue.roundtrip(&mut proto)?;
    assert!(proto.configure_count > 0, "compositor sent initial xdg_surface configure");

    let client = NeoDeskComp::new(&control_sock);
    let wins = client.windows()?;
    assert_eq!(wins.len(), 1);
    assert_eq!(wins[0].wm_class, "org.neodesk.TestClient");
    assert_eq!(wins[0].title, "NeoDesk Test Window");
    assert_eq!(wins[0].workspace, "1");

    let (workspaces, active_ws) = client.workspaces()?;
    assert_eq!(active_ws, "1");
    assert!(workspaces.iter().any(|w| w.name == "1" && w.active && w.windows == 1));

    let active = client.active_window()?.ok_or("expected focused active window")?;
    assert_eq!(active.address, wins[0].address);
    assert_eq!(active.wm_class, "org.neodesk.TestClient");
    assert_eq!(active.pid, Some(std::process::id()));

    client.snap_window(&wins[0].address, true, 40, 60, 600, 400)?;
    let snapped = client.active_window()?.ok_or("expected snapped active window")?;
    assert!(snapped.floating);

    client.minimise_window(&wins[0])?;
    assert_eq!(client.windows()?[0].workspace, neodesk_core::compositor::MINIMISED_WORKSPACE);

    client.restore_window(&wins[0])?;
    assert_eq!(client.windows()?[0].workspace, "1");

    client.move_window_to_workspace(&wins[0], "2")?;
    assert_eq!(client.windows()?[0].workspace, "2");

    client.close_window(&wins[0])?;
    queue.roundtrip(&mut proto)?;
    assert!(proto.close_count > 0, "client received xdg_toplevel.close");

    toplevel.destroy();
    xdg_surf.destroy();
    surface.destroy();
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.windows()?, Vec::new());

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn atomic_session_lock_stays_locked_if_lock_client_crashes_without_unlocking() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-lock";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    {
        let stream = UnixStream::connect(runtime.join(wayland_name))?;
        let conn = Connection::from_socket(stream)?;
        let mut queue = conn.new_event_queue::<ProtoClient>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut proto = ProtoClient::default();
        queue.roundtrip(&mut proto)?;

        let lock = proto.lock_mgr.as_ref().ok_or("missing ext_session_lock_manager_v1")?.lock(&qh, ());
        let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
        let output = proto.output.as_ref().ok_or("missing wl_output")?;
        let _lock_surface = lock.get_lock_surface(&surface, output, &qh, ());
        queue.roundtrip(&mut proto)?;
        assert!(proto.locked_count > 0, "compositor confirmed ext-session-lock-v1 locked");
        assert!(proto.lock_surface_configure_count > 0, "compositor configured lock surface");
        surface.commit();
        queue.roundtrip(&mut proto)?;

        assert_eq!(client.send(&Request::LockState)?, Reply::LockState { locked: true, lock_client_alive: true });
        // Drop lock connection WITHOUT calling unlock_and_destroy (simulates lock crash on lid resume).
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let state = client.send(&Request::LockState)?;
        if state == (Reply::LockState { locked: true, lock_client_alive: false }) {
            break;
        }
        assert!(Instant::now() < deadline, "expected locked=true, lock_client_alive=false, got {state:?}");
        thread::sleep(Duration::from_millis(20));
    }

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct GlobalCollector {
    interfaces: std::collections::BTreeSet<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for GlobalCollector {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            state.interfaces.insert(interface);
        }
    }
}

#[test]
fn advertises_complete_desktop_and_gaming_wayland_protocols() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-protocols";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<GlobalCollector>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut collector = GlobalCollector::default();
    queue.roundtrip(&mut collector)?;

    let required = [
        "wl_compositor",
        "wl_shm",
        "wl_seat",
        "wl_output",
        "xdg_wm_base",
        "zwlr_layer_shell_v1",
        "zxdg_decoration_manager_v1",
        "wp_fractional_scale_manager_v1",
        "ext_session_lock_manager_v1",
        "ext_idle_notifier_v1",
        "zwp_idle_inhibit_manager_v1",
        "ext_data_control_manager_v1",
        "zwlr_data_control_manager_v1",
        "zwp_text_input_manager_v3",
        "zwp_virtual_keyboard_manager_v1",
        "zwp_pointer_constraints_v1",
        "zwp_relative_pointer_manager_v1",
        "wp_cursor_shape_manager_v1",
        "xdg_activation_v1",
        "ext_foreign_toplevel_list_v1",
        "wp_presentation",
        "wp_viewporter",
        "wp_single_pixel_buffer_manager_v1",
        "zwlr_screencopy_manager_v1",
        "zwlr_output_manager_v1",
        "zwlr_output_power_manager_v1",
        "zwlr_gamma_control_manager_v1",
        "wp_tearing_control_manager_v1",
        "zwp_pointer_gestures_v1",
        "zwp_keyboard_shortcuts_inhibit_manager_v1",
        "wp_content_type_manager_v1",
        "wp_alpha_modifier_v1",
    ];
    for iface in required {
        assert!(
            collector.interfaces.contains(iface),
            "neodesk-comp must advertise Wayland protocol '{iface}'; saw {:?}",
            collector.interfaces
        );
    }

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}
