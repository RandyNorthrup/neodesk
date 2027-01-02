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

use neodesk_core::compositor::neodesk::{Event, NeoDeskComp, Reply, Request, WireIdleInhibitor};
use neodesk_core::compositor::{Backend, Mode, MonitorConfig};
use smithay::reexports::x11rb::connection::Connection as _;
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ChangeGCAux, ClientMessageEvent, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, PropMode,
    Rectangle as X11Rectangle, WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_subcompositor,
    wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options as CaptureOptions},
    ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
use wayland_protocols::wp::alpha_modifier::v1::client::{wp_alpha_modifier_surface_v1, wp_alpha_modifier_v1};
use wayland_protocols::wp::commit_timing::v1::client::{wp_commit_timer_v1, wp_commit_timing_manager_v1};
use wayland_protocols::wp::fifo::v1::client::{wp_fifo_manager_v1, wp_fifo_v1};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::system_bell::v1::client::xdg_system_bell_v1;
use wayland_protocols::xdg::toplevel_icon::v1::client::{xdg_toplevel_icon_manager_v1, xdg_toplevel_icon_v1};
use wayland_protocols::xdg::toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1;
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
    zwlr_output_power_v1::{self, ZwlrOutputPowerV1},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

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
    spawn_headless_with(runtime, config_home, state_home, wayland_name, scale, &[])
}

/// [`spawn_headless`] with more arguments, such as `--output WxH` for another monitor.
fn spawn_headless_with(
    runtime: &Path,
    config_home: &Path,
    state_home: &Path,
    wayland_name: &str,
    scale: &str,
    extra: &[&str],
) -> Result<(CompGuard, PathBuf, PathBuf), Box<dyn Error>> {
    spawn_headless_in(runtime, config_home, state_home, wayland_name, scale, extra, &[])
}

/// [`spawn_headless_with`] with more environment variables.
fn spawn_headless_in(
    runtime: &Path,
    config_home: &Path,
    state_home: &Path,
    wayland_name: &str,
    scale: &str,
    extra: &[&str],
    environment: &[(&str, &str)],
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
        .args(extra)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("XDG_CONFIG_HOME", config_home)
        .env("XDG_STATE_HOME", state_home)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .envs(environment.iter().copied())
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
        blocked: false,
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
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    output: Option<wl_output::WlOutput>,
    seat: Option<wl_seat::WlSeat>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    dialogs: Option<xdg_wm_dialog_v1::XdgWmDialogV1>,
    lock_mgr: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    fifo_mgr: Option<wp_fifo_manager_v1::WpFifoManagerV1>,
    timing_mgr: Option<wp_commit_timing_manager_v1::WpCommitTimingManagerV1>,
    power_mgr: Option<ZwlrOutputPowerManagerV1>,
    /// Frame callbacks that were answered: that many pictures were shown.
    pictures_shown: usize,
    alpha_mgr: Option<wp_alpha_modifier_v1::WpAlphaModifierV1>,
    security_ctx_mgr: Option<wp_security_context_manager_v1::WpSecurityContextManagerV1>,
    system_bell: Option<xdg_system_bell_v1::XdgSystemBellV1>,
    toplevel_icon_mgr: Option<xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1>,
    toplevel_tag_mgr: Option<xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1>,
    idle_inhibit_mgr: Option<ZwpIdleInhibitManagerV1>,
    idle_notifier: Option<ExtIdleNotifierV1>,
    idle_idled: usize,
    idle_resumed: usize,
    advertised_globals: Vec<String>,
    last_activation_token: Option<String>,
    configure_count: u32,
    last_configure_size: (i32, i32),
    last_configure_states: Vec<u32>,
    active_toplevels: std::collections::HashSet<wayland_client::backend::ObjectId>,
    close_count: u32,
    locked_count: u32,
    lock_surface_configure_count: u32,
    keyboard_enter_count: u32,
    /// The surface that has the keyboard.
    keyboard_focus: Option<wayland_client::backend::ObjectId>,
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => {
                state.keyboard_enter_count += 1;
                state.keyboard_focus = Some(surface.id());
            }
            wl_keyboard::Event::Leave { .. } => state.keyboard_focus = None,
            _ => {}
        }
    }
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
            state.advertised_globals.push(interface.clone());
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(5), qh, ())),
                "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
                "wl_output" => state.output = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, version.min(7), qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.xdg_wm_base = Some(registry.bind(name, version.min(5), qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, version.min(4), qh, ())),
                "xdg_activation_v1" => state.activation = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_dialog_v1" => state.dialogs = Some(registry.bind(name, 1, qh, ())),
                "ext_session_lock_manager_v1" => state.lock_mgr = Some(registry.bind(name, 1, qh, ())),
                "wp_fifo_manager_v1" => state.fifo_mgr = Some(registry.bind(name, 1, qh, ())),
                "wp_commit_timing_manager_v1" => state.timing_mgr = Some(registry.bind(name, 1, qh, ())),
                "zwlr_output_power_manager_v1" => state.power_mgr = Some(registry.bind(name, 1, qh, ())),
                "wp_alpha_modifier_v1" => state.alpha_mgr = Some(registry.bind(name, 1, qh, ())),
                "wp_security_context_manager_v1" => state.security_ctx_mgr = Some(registry.bind(name, 1, qh, ())),
                "xdg_system_bell_v1" => state.system_bell = Some(registry.bind(name, 1, qh, ())),
                "xdg_toplevel_icon_manager_v1" => state.toplevel_icon_mgr = Some(registry.bind(name, 1, qh, ())),
                "xdg_toplevel_tag_manager_v1" => state.toplevel_tag_mgr = Some(registry.bind(name, 1, qh, ())),
                "zwp_idle_inhibit_manager_v1" => state.idle_inhibit_mgr = Some(registry.bind(name, 1, qh, ())),
                "ext_idle_notifier_v1" => state.idle_notifier = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ProtoClient {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wp_fifo_manager_v1::WpFifoManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_fifo_manager_v1::WpFifoManagerV1,
        _: wp_fifo_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_fifo_v1::WpFifoV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_fifo_v1::WpFifoV1,
        _: wp_fifo_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputPowerManagerV1,
        _: <ZwlrOutputPowerManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputPowerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputPowerV1,
        _: zwlr_output_power_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_commit_timing_manager_v1::WpCommitTimingManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
        _: wp_commit_timing_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_commit_timer_v1::WpCommitTimerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_commit_timer_v1::WpCommitTimerV1,
        _: wp_commit_timer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_positioner::XdgPositioner, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_positioner::XdgPositioner,
        _: xdg_positioner::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_popup::XdgPopup,
        _: xdg_popup::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.pictures_shown += 1;
        }
    }
}

impl Dispatch<wp_alpha_modifier_v1::WpAlphaModifierV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_alpha_modifier_v1::WpAlphaModifierV1,
        _: wp_alpha_modifier_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1,
        _: wp_alpha_modifier_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_security_context_manager_v1::WpSecurityContextManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_security_context_manager_v1::WpSecurityContextManagerV1,
        _: wp_security_context_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_security_context_v1::WpSecurityContextV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wp_security_context_v1::WpSecurityContextV1,
        _: wp_security_context_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_system_bell_v1::XdgSystemBellV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_system_bell_v1::XdgSystemBellV1,
        _: xdg_system_bell_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1,
        _: xdg_toplevel_tag_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.last_activation_token = Some(token);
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
impl Dispatch<wl_shm::WlShm, ()> for ProtoClient {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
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
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            answer_ping(wm, serial, conn);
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
        toplevel: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                state.last_configure_size = (width, height);
                state.last_configure_states =
                    states.as_chunks::<4>().0.iter().copied().map(u32::from_ne_bytes).collect();
                if state.last_configure_states.contains(&u32::from(xdg_toplevel::State::Activated)) {
                    state.active_toplevels.insert(toplevel.id());
                } else {
                    state.active_toplevels.remove(&toplevel.id());
                }
            }
            xdg_toplevel::Event::Close => {
                state.close_count += 1;
            }
            _ => {}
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

    // A real buffer with a client-side shadow: the visible frame is 160x60 at (20, 20) inside a 200x100 buffer.
    let (buffer_w, buffer_h) = (200, 100);
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(buffer_w * buffer_h * 4)?)?;
    let pool = proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        buffer_w * buffer_h * 4,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(0, buffer_w, buffer_h, buffer_w * 4, wl_shm::Format::Argb8888, &qh, ());
    xdg_surf.set_window_geometry(20, 20, 160, 60);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let client = NeoDeskComp::new(&control_sock);
    // Lay the workspace out again now that the shadow offset is known (leaving and coming back relays it out).
    client.switch_workspace("2")?;
    client.switch_workspace("1")?;
    // Tiled alone on a 1280x800 output: the frame (not the shadow) starts gaps_out + border = 6 px in.
    let placed = client.wire_windows()?;
    assert_eq!(
        (placed[0].x, placed[0].y, placed[0].width, placed[0].height),
        (6, 6, 160, 60),
        "the window's frame sits in its tile, its shadow outside"
    );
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
    assert!(!snapped.floating, "a snapped window tiles; it never floats");

    client.minimise_window(&wins[0])?;
    assert_eq!(client.windows()?[0].workspace, neodesk_core::compositor::MINIMISED_WORKSPACE);

    client.restore_window(&wins[0])?;
    assert_eq!(client.windows()?[0].workspace, "1");

    client.move_window_to_workspace(&wins[0], "2")?;
    assert_eq!(client.windows()?[0].workspace, "2");
    // Snapped to the left tile, minimised, restored, then sent away: it keeps its tile throughout, and a
    // window on another workspace keeps reporting its frame (workspace thumbnails draw it there).
    let away = client.wire_windows()?;
    assert_eq!((away[0].x, away[0].y, away[0].width, away[0].height), (6, 6, 160, 60));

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

/// One mapped test window and the protocol objects that keep it alive.
struct TestWindow {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    buffer: wl_buffer::WlBuffer,
    _file: std::fs::File,
}

/// Answer the compositor's ping at once: `EventQueue::roundtrip()` can read it last and return with the answer unsent.
fn answer_ping(wm: &xdg_wm_base::XdgWmBase, serial: u32, conn: &Connection) {
    wm.pong(serial);
    let _ = conn.flush(); // a lost connection shows at the next read
}

/// Map a window titled `title`: a 200x100 buffer whose visible frame is 160x60 at (20, 20).
fn map_test_window(
    proto: &mut ProtoClient,
    queue: &mut EventQueue<ProtoClient>,
    qh: &QueueHandle<ProtoClient>,
    title: &str,
) -> Result<TestWindow, Box<dyn Error>> {
    let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(qh, ());
    map_test_surface(proto, queue, qh, surface, title)
}

/// [`map_test_window`] for a surface that exists already.
fn map_test_surface(
    proto: &mut ProtoClient,
    queue: &mut EventQueue<ProtoClient>,
    qh: &QueueHandle<ProtoClient>,
    surface: wl_surface::WlSurface,
    title: &str,
) -> Result<TestWindow, Box<dyn Error>> {
    let xdg_surface = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.get_xdg_surface(&surface, qh, ());
    let toplevel = xdg_surface.get_toplevel(qh, ());
    toplevel.set_app_id("org.neodesk.MonitorTest".to_owned());
    toplevel.set_title(title.to_owned());
    surface.commit();
    queue.roundtrip(proto)?;
    let (buffer_w, buffer_h) = (200, 100);
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(buffer_w * buffer_h * 4)?)?;
    let pool = proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        buffer_w * buffer_h * 4,
        qh,
        (),
    );
    let buffer = pool.create_buffer(0, buffer_w, buffer_h, buffer_w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    xdg_surface.set_window_geometry(20, 20, 160, 60);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(proto)?;
    Ok(TestWindow { surface, xdg_surface, toplevel, buffer, _file: file })
}

wayland_client::delegate_noop!(ProtoClient: ignore wl_region::WlRegion);
wayland_client::delegate_noop!(ProtoClient: ignore xdg_wm_dialog_v1::XdgWmDialogV1);
wayland_client::delegate_noop!(ProtoClient: ignore xdg_dialog_v1::XdgDialogV1);
wayland_client::delegate_noop!(SmoothScrollClient: ignore xdg_wm_dialog_v1::XdgWmDialogV1);
wayland_client::delegate_noop!(SmoothScrollClient: ignore xdg_dialog_v1::XdgDialogV1);

/// An app that ends while it has the keyboard, with its window destroyed before its surface and its keyboard (`#345`).
///
/// libwayland destroys the objects of an app that is gone in the order of their ids. With the window gone, the focus
/// moves on, and the compositor tells the app's keyboard, which still exists, that it left the surface.
#[test]
fn an_app_that_ends_with_the_keyboard_does_not_take_the_desktop_down() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let wayland_name = "wayland-neodesk-dying";
    let (mut guard, control_sock, _) =
        spawn_headless(&runtime, &tmp.path().join("config"), &tmp.path().join("state"), wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    // Two ids below the surface's become free: the window gets them.
    let compositor = proto.compositor.clone().ok_or("missing wl_compositor")?;
    let regions = [compositor.create_region(&qh, ()), compositor.create_region(&qh, ())];
    let surface = compositor.create_surface(&qh, ());
    for region in regions {
        region.destroy();
    }
    queue.roundtrip(&mut proto)?;
    let window = map_test_surface(&mut proto, &mut queue, &qh, surface, "dying")?;
    let keyboard = proto.seat.as_ref().ok_or("missing wl_seat")?.get_keyboard(&qh, ());
    queue.roundtrip(&mut proto)?;
    let id = |object: wayland_client::backend::ObjectId| object.protocol_id();
    assert!(id(window.toplevel.id()) < id(window.surface.id()), "the window goes before its surface");
    assert!(id(window.surface.id()) < id(keyboard.id()), "the keyboard goes last");
    assert_eq!(proto.keyboard_enter_count, 1, "the app has the keyboard");
    assert_eq!(client.wire_windows()?.len(), 1);

    drop((queue, proto, window, keyboard, conn)); // the connection closes, as when the app crashes

    let deadline = Instant::now() + Duration::from_secs(5);
    while guard.child.try_wait()?.is_none() && !client.wire_windows().is_ok_and(|windows| windows.is_empty()) {
        assert!(Instant::now() < deadline, "the window of the app that ended goes away");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(guard.child.try_wait()?.is_none(), "the desktop goes on when an app ends");
    Ok(())
}

/// The window titled `title`'s frame `(x, y, width, height)` as the compositor reports it.
fn frame_of(client: &NeoDeskComp, title: &str) -> Result<(i32, i32, i32, i32), Box<dyn Error>> {
    let window = client.wire_windows()?.into_iter().find(|w| w.title == title).ok_or("window not listed")?;
    Ok((window.x, window.y, window.width, window.height))
}

/// The `(monitor, workspace)` pairs the monitors show, sorted.
fn shown_workspaces(client: &NeoDeskComp) -> Result<Vec<(String, String)>, Box<dyn Error>> {
    let (list, _) = client.workspaces()?;
    let mut shown: Vec<(String, String)> = list.into_iter().filter(|w| w.active).map(|w| (w.monitor, w.name)).collect();
    shown.sort();
    Ok(shown)
}

#[test]
fn a_window_minimises_when_its_app_asks_and_comes_back_with_its_dialogs() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-minimise";
    let (mut guard, control, _) =
        spawn_headless(&runtime, &tmp.path().join("config"), &tmp.path().join("state"), name, "1")?;
    let client = NeoDeskComp::new(&control);
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;
    let places = || -> Result<Vec<(String, String)>, Box<dyn Error>> {
        let mut places: Vec<_> = client.windows()?.into_iter().map(|w| (w.title, w.workspace)).collect();
        places.sort();
        Ok(places)
    };
    let at = |editor: &str, dialog: &str, player: &str| {
        [("dialog", dialog), ("editor", editor), ("player", player)].map(|(a, b)| (a.to_owned(), b.to_owned())).to_vec()
    };
    let away = neodesk_core::compositor::MINIMISED_WORKSPACE;

    let editor = map_test_window(&mut proto, &mut queue, &qh, "editor")?;
    let player = map_test_window(&mut proto, &mut queue, &qh, "player")?;
    let dialog = map_test_window(&mut proto, &mut queue, &qh, "dialog")?;
    dialog.toplevel.set_parent(Some(&editor.toplevel));
    queue.roundtrip(&mut proto)?;
    assert_eq!(places()?, at("1", "1", "1"));
    assert_eq!(proto.active_toplevels, [dialog.toplevel.id()].into());
    let beside_editor = frame_of(&client, "player")?;

    editor.toplevel.set_minimized();
    queue.roundtrip(&mut proto)?;
    assert_eq!(places()?, at(away, away, "1"), "its dialog goes with it");
    assert_ne!(frame_of(&client, "player")?, beside_editor, "the other window gets the place");
    queue.roundtrip(&mut proto)?;
    // Wine takes "active" as the sign that its window is no longer minimised.
    assert_eq!(proto.active_toplevels, [player.toplevel.id()].into(), "a minimised window is not active");

    let editor_window = client.windows()?.into_iter().find(|w| w.title == "editor").ok_or("no window")?;
    client.restore_window(&editor_window)?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(places()?, at("1", "1", "1"), "its dialog comes back with it");
    assert_eq!(proto.active_toplevels, [dialog.toplevel.id()].into(), "and has the keyboard, as before");

    // A game asks when it loses the keyboard. With its workspace out of sight, it is to come back with the workspace.
    client.switch_workspace("2")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [].into(), "nothing is active on an empty workspace");
    player.toplevel.set_minimized();
    queue.roundtrip(&mut proto)?;
    assert_eq!(places()?, at("1", "1", "1"));
    client.switch_workspace("1")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [dialog.toplevel.id()].into());

    // The same goes for the lock screen.
    let lock = proto.lock_mgr.as_ref().ok_or("missing ext_session_lock_manager_v1")?.lock(&qh, ());
    queue.roundtrip(&mut proto)?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [].into(), "nothing is active behind the lock screen");
    player.toplevel.set_minimized();
    queue.roundtrip(&mut proto)?;
    assert_eq!(places()?, at("1", "1", "1"));
    lock.unlock_and_destroy();
    queue.roundtrip(&mut proto)?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [dialog.toplevel.id()].into());

    // A message that doesn't say which window it belongs to: a window of the same app with a fixed size.
    let notice = map_test_window(&mut proto, &mut queue, &qh, "notice")?;
    notice.toplevel.set_min_size(160, 60);
    notice.toplevel.set_max_size(160, 60);
    notice.surface.commit();
    queue.roundtrip(&mut proto)?;
    for (ask, expected) in [(true, away), (false, "1")] {
        if ask {
            editor.toplevel.set_minimized();
        } else {
            client.restore_window(&editor_window)?;
        }
        queue.roundtrip(&mut proto)?;
        let mut all = at(expected, expected, "1");
        all.insert(2, ("notice".to_owned(), expected.to_owned()));
        assert_eq!(places()?, all);
    }
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [notice.toplevel.id()].into(), "it had the keyboard last");
    // The app takes the message away meanwhile.
    editor.toplevel.set_minimized();
    queue.roundtrip(&mut proto)?;
    notice.surface.attach(None, 0, 0);
    notice.surface.commit();
    queue.roundtrip(&mut proto)?;
    client.restore_window(&editor_window)?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [dialog.toplevel.id()].into(), "a window that isn't there gets no keyboard");
    proto.active_toplevels.clear();
    notice.toplevel.destroy();
    queue.roundtrip(&mut proto)?;

    for window in [&player, &editor] {
        window.toplevel.set_minimized();
    }
    queue.roundtrip(&mut proto)?;
    assert_eq!(places()?, at(away, away, away));
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.active_toplevels, [].into(), "nothing is left to be active");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn every_monitor_shows_its_own_workspace_and_its_windows_tile_on_it() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let wayland_name = "wayland-neodesk-monitors";
    let (mut guard, control_sock, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        wayland_name,
        "1",
        &["--output", "1920x1080"],
    )?;
    let client = NeoDeskComp::new(&control_sock);
    let both = vec![("HEADLESS-1".to_owned(), "1".to_owned()), ("HEADLESS-2".to_owned(), "2".to_owned())];

    // Two monitors left to right, the first focused, each showing a workspace of its own.
    let layout: Vec<(String, i64, bool)> = client.monitors()?.into_iter().map(|m| (m.name, m.x, m.focused)).collect();
    assert_eq!(layout, vec![("HEADLESS-1".to_owned(), 0, true), ("HEADLESS-2".to_owned(), 1280, false)]);
    assert_eq!(shown_workspaces(&client)?, both);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    // A window opened while the first monitor has focus tiles there: gaps_out (4) + border (2) in.
    let _first = map_test_window(&mut proto, &mut queue, &qh, "first")?;
    client.switch_workspace("3")?; // leave and come back: the tile is laid out again with the frame known
    client.switch_workspace("1")?;
    assert_eq!(frame_of(&client, "first")?, (6, 6, 160, 60));

    // Focusing HEADLESS-2 directly (its own bar pill) keeps both monitors' workspaces intact.
    client.switch_workspace_on("2", Some("HEADLESS-2"))?;
    let focused: Vec<String> = client.monitors()?.into_iter().filter(|m| m.focused).map(|m| m.name).collect();
    assert_eq!(focused, vec!["HEADLESS-2".to_owned()]);
    assert_eq!(client.workspaces()?.1, "2");
    assert_eq!(shown_workspaces(&client)?, both);
    assert_eq!(frame_of(&client, "first")?, (6, 6, 160, 60), "the first monitor's window keeps its tile");

    // A window opened now tiles on the second monitor: 1280 + gaps_out + border in.
    let _second = map_test_window(&mut proto, &mut queue, &qh, "second")?;
    client.switch_workspace("3")?;
    client.switch_workspace("2")?;
    assert_eq!(frame_of(&client, "second")?, (1286, 6, 160, 60));
    assert_eq!(frame_of(&client, "first")?, (6, 6, 160, 60));

    // Super+1 while active on HEADLESS-2 (which shows "2", while HEADLESS-1 shows "1") SWAPS workspaces:
    // HEADLESS-2 now shows "1" (with "first" tiled on HEADLESS-2), HEADLESS-1 now shows "2" (with "second"
    // tiled on HEADLESS-1), and focus stays on HEADLESS-2.
    client.switch_workspace("1")?;
    let focused_after_swap: Vec<String> =
        client.monitors()?.into_iter().filter(|m| m.focused).map(|m| m.name).collect();
    assert_eq!(focused_after_swap, vec!["HEADLESS-2".to_owned()], "focus stays on the active monitor on swap");
    assert_eq!(client.workspaces()?.1, "1");
    assert_eq!(
        shown_workspaces(&client)?,
        vec![("HEADLESS-1".to_owned(), "2".to_owned()), ("HEADLESS-2".to_owned(), "1".to_owned())]
    );
    assert_eq!(frame_of(&client, "first")?, (1286, 6, 160, 60), "first moved with ws 1 onto HEADLESS-2");
    assert_eq!(frame_of(&client, "second")?, (6, 6, 160, 60), "second moved with ws 2 onto HEADLESS-1");

    // Super+5 (unshown workspace) while active on HEADLESS-2 creates ws 5 on HEADLESS-2 and parks ws 1
    // (with "first") in the background, still listed as an inactive workspace with 1 window.
    client.switch_workspace("5")?;
    assert_eq!(
        shown_workspaces(&client)?,
        vec![("HEADLESS-1".to_owned(), "2".to_owned()), ("HEADLESS-2".to_owned(), "5".to_owned())]
    );
    let (all_ws, active_ws) = client.workspaces()?;
    assert_eq!(active_ws, "5");
    let parked = all_ws.iter().find(|w| w.name == "1").ok_or("parked workspace 1 must stay listed")?;
    assert!(
        !parked.active && parked.monitor.is_empty() && parked.windows == 1,
        "parked ws 1 stays inactive in background with its open window: {parked:?}"
    );

    // Clicking [1] on HEADLESS-1's bar brings parked ws 1 onto HEADLESS-1 (parking ws 2 with "second").
    client.switch_workspace_on("1", Some("HEADLESS-1"))?;
    assert_eq!(frame_of(&client, "first")?, (6, 6, 160, 60), "ws 1 restored onto HEADLESS-1");
    // Clicking [2] on HEADLESS-2's bar brings parked ws 2 onto HEADLESS-2.
    client.switch_workspace_on("2", Some("HEADLESS-2"))?;
    assert_eq!(shown_workspaces(&client)?, both);

    // Moving the first window to the second monitor's workspace tiles it there beside the second; no frame
    // crosses the edge between the monitors, and the first monitor keeps showing its own workspace.
    let first = client.windows()?.into_iter().find(|w| w.title == "first").ok_or("first window not listed")?;
    client.move_window_to_workspace(&first, "2")?;
    let (first_x, _, first_w, _) = frame_of(&client, "first")?;
    let (second_x, _, second_w, _) = frame_of(&client, "second")?;
    assert_ne!(first_x, second_x, "two windows on one monitor take two tiles");
    for (x, width) in [(first_x, first_w), (second_x, second_w)] {
        assert!(x >= 1280 && x + width <= 1280 + 1920, "a frame at x {x}, {width} wide stays on the second monitor");
    }
    assert_eq!(shown_workspaces(&client)?, both);

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Where one window capture stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum FrameOutcome {
    #[default]
    Waiting,
    Ready,
    Failed,
}

/// A real `ext-image-copy-capture-v1` client: the same protocol path the workspace thumbnails use.
#[derive(Default)]
struct CaptureClient {
    shm: Option<wl_shm::WlShm>,
    toplevel_list: Option<ExtForeignToplevelListV1>,
    source_manager: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    capture_manager: Option<ExtImageCopyCaptureManagerV1>,
    handles: Vec<(String, ExtForeignToplevelHandleV1)>,
    session_size: Option<(u32, u32)>,
    session_done: bool,
    session_stopped: bool,
    frame_outcome: FrameOutcome,
}

impl Dispatch<wl_registry::WlRegistry, ()> for CaptureClient {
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
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "ext_foreign_toplevel_list_v1" => {
                    state.toplevel_list = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    state.source_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.capture_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for CaptureClient {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::Event::Toplevel {
            toplevel,
        } = event
        {
            state.handles.push((String::new(), toplevel));
        }
    }

    // `toplevel` creates a handle object, and wayland-client needs its type and user data up front.
    wayland_client::event_created_child!(CaptureClient, ExtForeignToplevelListV1, [
        wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE
            => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for CaptureClient {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::Event::Identifier {
            identifier,
        } = event
            && let Some(entry) = state.handles.iter_mut().find(|(_, h)| h.id() == handle.id())
        {
            entry.0 = identifier;
        }
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for CaptureClient {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        _: wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCaptureSourceV1, ()> for CaptureClient {
    fn event(
        _: &mut Self,
        _: &ExtImageCaptureSourceV1,
        _: wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for CaptureClient {
    fn event(
        _: &mut Self,
        _: &ExtImageCopyCaptureManagerV1,
        _: wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for CaptureClient {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => state.session_size = Some((width, height)),
            Event::Done => state.session_done = true,
            Event::Stopped => state.session_stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for CaptureClient {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Ready => state.frame_outcome = FrameOutcome::Ready,
            Event::Failed { .. } => state.frame_outcome = FrameOutcome::Failed,
            _ => {}
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for CaptureClient {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for CaptureClient {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for CaptureClient {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Capture `stable_id` on a worker thread: a compositor that never answers must fail the test by timeout,
/// never hang the suite.
fn capture_window_blocking(socket_path: &Path, stable_id: &str) -> Result<Vec<u8>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let path = socket_path.to_path_buf();
    let id = stable_id.to_owned();
    thread::spawn(move || {
        let _ = tx.send(capture_window_on_thread(&path, &id));
    });
    rx.recv_timeout(Duration::from_secs(10))
        .map_err(|_| "the compositor never answered the capture frame within 10 s".to_owned())?
}

fn capture_window_on_thread(socket_path: &Path, stable_id: &str) -> Result<Vec<u8>, String> {
    use std::os::unix::fs::FileExt as _;

    let stream = UnixStream::connect(socket_path).map_err(|e| format!("connect: {e}"))?;
    let conn = Connection::from_socket(stream).map_err(|e| format!("connection: {e}"))?;
    let mut queue = conn.new_event_queue::<CaptureClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut cap = CaptureClient::default();
    queue.roundtrip(&mut cap).map_err(|e| format!("registry roundtrip: {e}"))?;
    queue.roundtrip(&mut cap).map_err(|e| format!("toplevel roundtrip: {e}"))?;

    let handle = cap
        .handles
        .iter()
        .find(|(identifier, _)| identifier == stable_id)
        .map(|(_, h)| h.clone())
        .ok_or_else(|| format!("no foreign toplevel handle for {stable_id}"))?;
    let source = cap.source_manager.as_ref().ok_or("missing capture source manager")?.create_source(&handle, &qh, ());
    let session = cap.capture_manager.as_ref().ok_or("missing capture manager")?.create_session(
        &source,
        CaptureOptions::empty(),
        &qh,
        (),
    );
    queue.roundtrip(&mut cap).map_err(|e| format!("session roundtrip: {e}"))?;
    if cap.session_stopped || !cap.session_done {
        return Err("the capture session was stopped before it offered a buffer size".to_owned());
    }
    let (width, height) = cap.session_size.ok_or("the capture session offered no buffer size")?;
    if width == 0 || height == 0 {
        return Err("the capture session offered a zero buffer size".to_owned());
    }

    let byte_len = usize::try_from(width * height * 4).map_err(|e| format!("capture size: {e}"))?;
    let file = tempfile::tempfile().map_err(|e| format!("capture tempfile: {e}"))?;
    file.set_len(u64::try_from(byte_len).map_err(|e| format!("capture size: {e}"))?)
        .map_err(|e| format!("capture set_len: {e}"))?;
    let pool = cap.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        i32::try_from(byte_len).map_err(|e| format!("size: {e}"))?,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(
        0,
        i32::try_from(width).map_err(|e| format!("width: {e}"))?,
        i32::try_from(height).map_err(|e| format!("height: {e}"))?,
        i32::try_from(width * 4).map_err(|e| format!("stride: {e}"))?,
        wl_shm::Format::Xrgb8888,
        &qh,
        (),
    );
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(
        0,
        0,
        i32::try_from(width).map_err(|e| format!("width: {e}"))?,
        i32::try_from(height).map_err(|e| format!("height: {e}"))?,
    );
    frame.capture();
    while cap.frame_outcome == FrameOutcome::Waiting {
        queue.roundtrip(&mut cap).map_err(|e| format!("frame roundtrip: {e}"))?;
    }
    if cap.frame_outcome != FrameOutcome::Ready {
        return Err("the capture frame answered failed".to_owned());
    }
    let mut pixels = vec![0u8; byte_len];
    file.read_exact_at(&mut pixels, 0).map_err(|e| format!("read capture: {e}"))?;
    frame.destroy();
    buffer.destroy();
    pool.destroy();
    session.destroy();
    source.destroy();
    Ok(pixels)
}

#[test]
fn workspace_thumbnail_captures_active_and_away_window_pixels() -> TestResult {
    use std::os::unix::fs::FileExt as _;

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-capture";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let socket_path = runtime.join(wayland_name);

    // One real client window filled with a known opaque colour (B=0x30, G=0x20, R=0x10 in memory order).
    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let xdg_surf = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_app_id("org.neodesk.CaptureTest".to_owned());
    toplevel.set_title("Capture Test Window".to_owned());
    surface.commit();
    queue.roundtrip(&mut proto)?;
    assert!(proto.configure_count > 0, "compositor sent initial xdg_surface configure");

    let (buffer_w, buffer_h) = (200, 100);
    let mut fill_bytes = Vec::with_capacity(usize::try_from(buffer_w * buffer_h * 4)?);
    for _ in 0..buffer_w * buffer_h {
        fill_bytes.extend_from_slice(&[0x30, 0x20, 0x10, 0xff]);
    }
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(buffer_w * buffer_h * 4)?)?;
    file.write_all_at(&fill_bytes, 0)?;
    let pool = proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        buffer_w * buffer_h * 4,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(0, buffer_w, buffer_h, buffer_w * 4, wl_shm::Format::Argb8888, &qh, ());
    xdg_surf.set_window_geometry(20, 20, 160, 60);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let client = NeoDeskComp::new(&control_sock);
    let wins = client.wire_windows()?;
    assert_eq!(wins.len(), 1);
    let stable_id = wins[0].stable_id.clone();
    assert!(!stable_id.is_empty(), "the window has a foreign-toplevel stable id");

    // The window on the active workspace captures with its real pixels.
    let active_shot = capture_window_blocking(&socket_path, &stable_id)?;
    assert_eq!(active_shot.len(), 160 * 60 * 4, "capture is the window frame at scale 1");
    assert_eq!(&active_shot[0..3], &[0x30, 0x20, 0x10], "the active window's captured pixels are its own (B, G, R)");

    // The workspace thumbnail case: the user is on workspace 2, the window stays on workspace 1.
    client.switch_workspace("2")?;
    assert_eq!(client.wire_windows()?[0].workspace, "1");
    let away_shot = capture_window_blocking(&socket_path, &stable_id)?;
    assert_eq!(away_shot.len(), 160 * 60 * 4, "the away window captures at the same size");
    assert_eq!(&away_shot[0..3], &[0x30, 0x20, 0x10], "the away window's captured pixels are its own (B, G, R)");
    let centre = (30 * 160 + 80) * 4;
    assert_eq!(&away_shot[centre..centre + 3], &[0x30, 0x20, 0x10], "the away window's centre pixel matches");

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

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for GlobalCollector {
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

/// The memory process `pid` has written to, in kB.
fn allocated_kb(pid: u32) -> Result<u64, Box<dyn Error>> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let size = status.lines().find_map(|line| line.strip_prefix("RssAnon:")).ok_or("no RssAnon")?;
    Ok(size.trim().trim_end_matches(" kB").parse()?)
}

/// Mesa asks for a new list of protocols every time it looks at a window, and gives it back through `wl_fixes`.
#[test]
fn lists_of_protocols_that_are_given_back_leave_no_memory_behind() -> TestResult {
    const LISTS: u32 = 4000;
    const KEPT_KB: u64 = 4096; // 4000 lists that stay are 14 MB
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let wayland_name = "wayland-neodesk-registries";
    let (mut guard, control_sock, _) =
        spawn_headless(&runtime, &tmp.path().join("config"), &tmp.path().join("state"), wayland_name, "1")?;
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let take_and_give_back = |lists: u32| -> TestResult {
        for _ in 0..lists {
            registry_queue_init::<GlobalCollector>(&conn)?.0.destroy();
        }
        conn.roundtrip()?;
        Ok(())
    };

    take_and_give_back(LISTS / 10)?; // what the compositor allocates once
    let before = allocated_kb(guard.child.id())?;
    take_and_give_back(LISTS)?;
    let grown = allocated_kb(guard.child.id())?.saturating_sub(before);
    assert!(grown < KEPT_KB, "{LISTS} lists of protocols left {grown} kB in the compositor");

    NeoDeskComp::new(&control_sock).exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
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
        "ext_background_effect_manager_v1",
        "wp_presentation",
        "wp_viewporter",
        "wp_single_pixel_buffer_manager_v1",
        "wl_fixes",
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

#[derive(Default)]
struct LayerClient {
    compositor: Option<wl_compositor::WlCompositor>,
    output: Option<wl_output::WlOutput>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    configures: Vec<(u32, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for LayerClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor =
                        Some(reg.bind::<wl_compositor::WlCompositor, _, _>(name, version.min(5), qh, ()));
                }
                "wl_output" => {
                    state.output = Some(reg.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell =
                        Some(reg.bind::<zwlr_layer_shell_v1::ZwlrLayerShellV1, _, _>(name, version.min(4), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for LayerClient {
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

impl Dispatch<wl_surface::WlSurface, ()> for LayerClient {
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

impl Dispatch<wl_output::WlOutput, ()> for LayerClient {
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

impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for LayerClient {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for LayerClient {
    fn event(
        state: &mut Self,
        proxy: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, width, height } = event {
            proxy.ack_configure(serial);
            state.configures.push((width, height));
        }
    }
}

#[test]
fn wlr_layer_shell_sends_initial_configure_to_wallpaper_and_bar() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-layers";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<LayerClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut lc = LayerClient::default();
    queue.roundtrip(&mut lc)?;

    let comp = lc.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shell = lc.layer_shell.as_ref().ok_or("missing zwlr_layer_shell_v1")?.clone();
    let output = lc.output.clone();

    // 1. Wallpaper on Layer::Background anchored to all four edges (expects 1280x800).
    let wp_surf = comp.create_surface(&qh, ());
    let wp_layer = shell.get_layer_surface(
        &wp_surf,
        output.as_ref(),
        zwlr_layer_shell_v1::Layer::Background,
        "neodesk-wallpaper".to_owned(),
        &qh,
        (),
    );
    wp_layer.set_anchor(
        zwlr_layer_surface_v1::Anchor::Top
            | zwlr_layer_surface_v1::Anchor::Bottom
            | zwlr_layer_surface_v1::Anchor::Left
            | zwlr_layer_surface_v1::Anchor::Right,
    );
    wp_layer.set_exclusive_zone(-1);
    wp_surf.commit();
    queue.roundtrip(&mut lc)?;
    assert!(
        lc.configures.contains(&(1280, 800)),
        "wallpaper layer surface must receive initial 1280x800 configure; got {:?}",
        lc.configures
    );

    // 2. Top bar on Layer::Top anchored Top|Left|Right with 30px height (expects 1280x30).
    let bar_surf = comp.create_surface(&qh, ());
    let bar_layer = shell.get_layer_surface(
        &bar_surf,
        output.as_ref(),
        zwlr_layer_shell_v1::Layer::Top,
        "neodesk-bar".to_owned(),
        &qh,
        (),
    );
    bar_layer.set_anchor(
        zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left | zwlr_layer_surface_v1::Anchor::Right,
    );
    bar_layer.set_size(0, 30);
    bar_layer.set_exclusive_zone(30);
    bar_surf.commit();
    queue.roundtrip(&mut lc)?;
    assert!(
        lc.configures.contains(&(1280, 30)),
        "bar layer surface must receive initial 1280x30 configure; got {:?}",
        lc.configures
    );

    // 3. A monitor that is turned, or gets another scale, gives both their new size at once, without a commit of
    // theirs.
    lc.configures.clear();
    client.configure_monitor(&headless_1(|m| m.transform = Some(1)))?;
    queue.roundtrip(&mut lc)?;
    assert_eq!(lc.configures, [(800, 30), (800, 1280)], "turned by 90 degrees");
    lc.configures.clear();
    client.configure_monitor(&headless_1(|m| (m.transform, m.scale) = (Some(0), Some(2.0))))?;
    queue.roundtrip(&mut lc)?;
    assert_eq!(lc.configures, [(640, 30), (640, 400)], "upright again, at 200 percent");

    bar_layer.destroy();
    bar_surf.destroy();
    wp_layer.destroy();
    wp_surf.destroy();
    queue.roundtrip(&mut lc)?;

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// A change of the first headless monitor.
fn headless_1(change: impl FnOnce(&mut MonitorConfig)) -> MonitorConfig {
    let mut config = MonitorConfig {
        name: "HEADLESS-1".to_owned(),
        enabled: true,
        mode: None,
        position: None,
        scale: None,
        transform: None,
        vrr: None,
        mirror_of: None,
        primary: None,
    };
    change(&mut config);
    config
}

#[derive(Default)]
struct OutputWatchClient {
    outputs: Vec<(u32, wl_output::WlOutput)>,
    removed: Vec<u32>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for OutputWatchClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == "wl_output" => {
                let proxy = reg.bind(name, version.min(wl_output::REQ_RELEASE_SINCE), qh, ());
                state.outputs.push((name, proxy));
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(pos) = state.outputs.iter().position(|(id, _)| *id == name) {
                    let (_, proxy) = state.outputs.remove(pos);
                    if proxy.version() >= wl_output::REQ_RELEASE_SINCE {
                        proxy.release();
                    }
                    state.removed.push(name);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for OutputWatchClient {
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

#[test]
fn configure_monitor_applies_persists_reloads_and_rejects_invalid_requests() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");

    let (mut guard, control_sock, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        "wayland-neodesk-cfgmon-1",
        "1",
        &["--output", "1920x1080"],
    )?;
    let client = NeoDeskComp::new(&control_sock);
    assert!(client.supports_configure_monitor());

    let updated = MonitorConfig {
        name: "HEADLESS-2".to_owned(),
        enabled: true,
        mode: Some(Mode { width: 1600, height: 900, refresh_hz: 120.0 }),
        position: Some((-1280, 100)),
        scale: Some(1.25),
        transform: Some(1),
        vrr: Some(true),
        mirror_of: None,
        primary: None,
    };
    client.configure_monitor(&updated)?;

    let monitors = client.monitors()?;
    let second = monitors.iter().find(|m| m.name == "HEADLESS-2").ok_or("missing HEADLESS-2")?;
    assert!(second.enabled);
    assert_eq!(second.mode.width, 1600);
    assert_eq!(second.mode.height, 900);
    assert!((second.mode.refresh_hz - 120.0).abs() < 0.1);
    assert_eq!((second.x, second.y), (-1280, 100));
    assert!((second.scale - 1.25).abs() < 1e-6);
    assert_eq!(second.transform, 1);
    assert!(second.vrr);

    // Persisted atomically to $XDG_STATE_HOME/neodesk/monitors.json
    let store_path = state_home.join("neodesk").join("monitors.json");
    assert!(store_path.exists(), "monitors.json must be written");
    let store = neodesk_core::compositor::monitors::MonitorStore::load(&store_path)?;
    assert!(store.find("HEADLESS-2", "").is_some(), "HEADLESS-2 saved in monitors.json");

    // Invalid requests fail with clear diagnostics and leave state intact
    let unknown = MonitorConfig { name: "NO-SUCH-1".to_owned(), ..updated.clone() };
    assert!(client.configure_monitor(&unknown).unwrap_err().0.contains("unknown monitor"));

    let bad_scale = MonitorConfig { scale: Some(0.0), ..updated.clone() };
    assert!(client.configure_monitor(&bad_scale).unwrap_err().0.contains("scale"));

    let bad_transform = MonitorConfig { transform: Some(9), ..updated.clone() };
    assert!(client.configure_monitor(&bad_transform).unwrap_err().0.contains("transform"));

    let self_mirror = MonitorConfig { mirror_of: Some("HEADLESS-2".to_owned()), ..updated.clone() };
    assert!(client.configure_monitor(&self_mirror).unwrap_err().0.contains("cannot mirror itself"));

    client.exit_session()?;
    assert!(guard.child.wait()?.success());

    // Restart with the same state_home and verify persisted configuration is restored automatically
    let (mut guard2, control_sock2, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        "wayland-neodesk-cfgmon-2",
        "1",
        &["--output", "1920x1080"],
    )?;
    let client2 = NeoDeskComp::new(&control_sock2);
    let reloaded = client2.monitors()?;
    let second2 = reloaded.iter().find(|m| m.name == "HEADLESS-2").ok_or("missing reloaded HEADLESS-2")?;
    assert_eq!((second2.mode.width, second2.mode.height), (1600, 900));
    assert_eq!((second2.x, second2.y), (-1280, 100));
    assert!((second2.scale - 1.25).abs() < 1e-6);
    assert_eq!(second2.transform, 1);
    assert!(second2.vrr);

    client2.exit_session()?;
    assert!(guard2.child.wait()?.success());
    Ok(())
}

#[test]
fn turning_a_monitor_off_keeps_its_workspace_reachable_and_turning_it_on_restores_it() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-mon-toggle";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1920x1080"])?;
    let client = NeoDeskComp::new(&control_sock);

    // Watch wl_output globals on a real Wayland connection (exercises global_remove + wl_output.release)
    let watch_stream = UnixStream::connect(runtime.join(wayland_name))?;
    let watch_conn = Connection::from_socket(watch_stream)?;
    let mut watch_queue = watch_conn.new_event_queue::<OutputWatchClient>();
    let _watch_reg = watch_conn.display().get_registry(&watch_queue.handle(), ());
    let mut watcher = OutputWatchClient::default();
    watch_queue.roundtrip(&mut watcher)?;
    assert_eq!(watcher.outputs.len(), 2, "two wl_output globals initially");

    // Map Window 1 on HEADLESS-1 (workspace 1)
    let conn1 = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut q1 = conn1.new_event_queue::<ProtoClient>();
    let _r1 = conn1.display().get_registry(&q1.handle(), ());
    let mut c1 = ProtoClient::default();
    q1.roundtrip(&mut c1)?;
    let s1 = c1.compositor.as_ref().ok_or("c1 compositor")?.create_surface(&q1.handle(), ());
    let x1 = c1.xdg_wm_base.as_ref().ok_or("c1 xdg")?.get_xdg_surface(&s1, &q1.handle(), ());
    let t1 = x1.get_toplevel(&q1.handle(), ());
    t1.set_app_id("org.neodesk.First".to_owned());
    s1.commit();
    q1.roundtrip(&mut c1)?;

    // Focus HEADLESS-2 (workspace 2) and map Window 2 there
    client.switch_workspace_on("2", Some("HEADLESS-2"))?;
    let conn2 = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut q2 = conn2.new_event_queue::<ProtoClient>();
    let _r2 = conn2.display().get_registry(&q2.handle(), ());
    let mut c2 = ProtoClient::default();
    q2.roundtrip(&mut c2)?;
    let s2 = c2.compositor.as_ref().ok_or("c2 compositor")?.create_surface(&q2.handle(), ());
    let x2 = c2.xdg_wm_base.as_ref().ok_or("c2 xdg")?.get_xdg_surface(&s2, &q2.handle(), ());
    let t2 = x2.get_toplevel(&q2.handle(), ());
    t2.set_app_id("org.neodesk.Second".to_owned());
    s2.commit();
    q2.roundtrip(&mut c2)?;

    let before = client.wire_windows()?;
    assert_eq!(before.len(), 2);
    let win2 = before.iter().find(|w| w.wm_class == "org.neodesk.Second").ok_or("missing Second")?;
    assert_eq!(win2.workspace, "2");
    assert!(win2.x >= 1280, "Window 2 starts on HEADLESS-2 (x >= 1280), got {}", win2.x);

    // Turn HEADLESS-2 off
    let disable = MonitorConfig {
        name: "HEADLESS-2".to_owned(),
        enabled: false,
        mode: None,
        position: None,
        scale: None,
        transform: None,
        vrr: None,
        mirror_of: None,
        primary: None,
    };
    client.configure_monitor(&disable)?;

    // Turning off the last remaining monitor must be refused
    let disable_last = MonitorConfig { name: "HEADLESS-1".to_owned(), ..disable.clone() };
    assert!(client.configure_monitor(&disable_last).unwrap_err().0.contains("last screen"));

    // wl_output global for HEADLESS-2 was withdrawn cleanly without disconnecting the watcher
    watch_queue.roundtrip(&mut watcher)?;
    assert_eq!(watcher.outputs.len(), 1, "only one wl_output remains after disabling HEADLESS-2");
    assert_eq!(watcher.removed.len(), 1, "watcher observed global_remove");

    let mons = client.monitors()?;
    let m1 = mons.iter().find(|m| m.name == "HEADLESS-1").ok_or("m1")?;
    let m2 = mons.iter().find(|m| m.name == "HEADLESS-2").ok_or("m2")?;
    assert!(m1.enabled && m1.focused, "focus moved to HEADLESS-1");
    assert!(!m2.enabled && !m2.focused, "HEADLESS-2 is disabled and unfocused");

    // Both windows are still listed; switching to workspace 2 brings Window 2 onto HEADLESS-1
    assert_eq!(client.wire_windows()?.len(), 2, "no window lost when monitor turned off");
    client.switch_workspace("2")?;
    let on_ws2 = client.wire_windows()?;
    let moved = on_ws2.iter().find(|w| w.wm_class == "org.neodesk.Second").ok_or("Second still exists")?;
    assert_eq!(moved.monitor, "HEADLESS-1");
    assert!(moved.x < 1280 && moved.x + moved.width <= 1280, "Window 2 now tiles on HEADLESS-1: {moved:?}");

    // Turn HEADLESS-2 back on
    let enable = MonitorConfig { name: "HEADLESS-2".to_owned(), enabled: true, ..disable };
    client.configure_monitor(&enable)?;
    watch_queue.roundtrip(&mut watcher)?;
    assert_eq!(watcher.outputs.len(), 2, "HEADLESS-2 wl_output restored when re-enabled");
    assert!(client.monitors()?.iter().all(|m| m.enabled), "both monitors enabled again");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct ScaleClient {
    compositor: Option<wl_compositor::WlCompositor>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
    frac_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    scales: Vec<(u32, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ScaleClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(reg.bind(name, version.min(5), qh, ())),
                "xdg_wm_base" => state.xdg_wm_base = Some(reg.bind(name, version.min(5), qh, ())),
                "wp_fractional_scale_manager_v1" => state.frac_mgr = Some(reg.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for ScaleClient {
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
impl Dispatch<wl_surface::WlSurface, ()> for ScaleClient {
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
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ScaleClient {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            answer_ping(wm, serial, conn);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for ScaleClient {
    fn event(
        _: &mut Self,
        surf: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surf.ack_configure(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ScaleClient {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        _: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, ()> for ScaleClient {
    fn event(
        _: &mut Self,
        _: &wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        _: wp_fractional_scale_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, u32> for ScaleClient {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.scales.push((*tag, scale));
        }
    }
}

#[test]
fn per_output_fractional_scale_follows_each_monitor_and_live_scale_changes() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-frac-scale";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "2", &["--output", "1920x1080@1.25"])?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ScaleClient>();
    let qh = queue.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut sc = ScaleClient::default();
    queue.roundtrip(&mut sc)?;

    let comp = sc.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let xdg = sc.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let frac = sc.frac_mgr.as_ref().ok_or("missing wp_fractional_scale_manager_v1")?.clone();

    // Window 1 on HEADLESS-1 (scale 2.0 -> 240/120)
    let s1 = comp.create_surface(&qh, ());
    let _f1 = frac.get_fractional_scale(&s1, &qh, 1);
    let x1 = xdg.get_xdg_surface(&s1, &qh, ());
    let _t1 = x1.get_toplevel(&qh, ());
    s1.commit();
    queue.roundtrip(&mut sc)?;
    let last_for = |scales: &[(u32, u32)], tag: u32| scales.iter().rev().find(|(t, _)| *t == tag).map(|(_, v)| *v);
    assert_eq!(last_for(&sc.scales, 1), Some(240), "Window 1 on HEADLESS-1 gets scale 2.0 (240/120)");

    // Switch focus to HEADLESS-2 (scale 1.25 -> 150/120) and open Window 2 there
    client.switch_workspace_on("2", Some("HEADLESS-2"))?;
    let s2 = comp.create_surface(&qh, ());
    let _f2 = frac.get_fractional_scale(&s2, &qh, 2);
    let x2 = xdg.get_xdg_surface(&s2, &qh, ());
    let _t2 = x2.get_toplevel(&qh, ());
    s2.commit();
    queue.roundtrip(&mut sc)?;
    assert_eq!(last_for(&sc.scales, 2), Some(150), "Window 2 on HEADLESS-2 gets scale 1.25 (150/120)");

    // Live-change HEADLESS-2 scale to 1.5 -> Window 2 gets 180/120 while Window 1 stays 240/120
    client.configure_monitor(&MonitorConfig {
        name: "HEADLESS-2".to_owned(),
        enabled: true,
        mode: None,
        position: None,
        scale: Some(1.5),
        transform: None,
        vrr: None,
        mirror_of: None,
        primary: None,
    })?;
    queue.roundtrip(&mut sc)?;
    assert_eq!(last_for(&sc.scales, 2), Some(180), "Window 2 updates live to 1.5 (180/120)");
    assert_eq!(last_for(&sc.scales, 1), Some(240), "Window 1 stays at 2.0 (240/120)");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn monitor_disable_and_reenable_emits_workspace_changed_events() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-ws-events";

    let (mut guard, control_sock, events_sock) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1920x1080@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    let ev_stream = UnixStream::connect(&events_sock)?;
    ev_stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut ev_reader = BufReader::new(ev_stream);

    // Disable the unfocused secondary monitor (HEADLESS-2): clients watching events must hear
    // WorkspaceChanged so bars drop its workspace even though HEADLESS-1 stays on workspace "1".
    let disable = MonitorConfig {
        name: "HEADLESS-2".to_owned(),
        enabled: false,
        mode: None,
        position: None,
        scale: None,
        transform: None,
        vrr: None,
        mirror_of: None,
        primary: None,
    };
    client.configure_monitor(&disable)?;
    let mut line = String::new();
    ev_reader.read_line(&mut line).map_err(|e| format!("read_line after disable: {e}"))?;
    assert_eq!(serde_json::from_str::<Event>(&line)?, Event::WorkspaceChanged { workspace: "1".to_owned() });

    let Reply::Workspaces { workspaces: after_disable, .. } = client.send(&Request::Workspaces)? else {
        return Err("expected Workspaces reply after disable".into());
    };
    assert!(
        !after_disable.iter().any(|w| w.monitor == "HEADLESS-2"),
        "disabled monitor has no shown workspace: {after_disable:?}"
    );

    // Re-enable HEADLESS-2: it joins with its own workspace and emits WorkspaceChanged again.
    let enable = MonitorConfig { enabled: true, ..disable };
    client.configure_monitor(&enable)?;
    line.clear();
    ev_reader.read_line(&mut line).map_err(|e| format!("read_line after enable: {e}"))?;
    assert_eq!(serde_json::from_str::<Event>(&line)?, Event::WorkspaceChanged { workspace: "1".to_owned() });

    let Reply::Workspaces { workspaces: after_enable, .. } = client.send(&Request::Workspaces)? else {
        return Err("expected Workspaces reply after enable".into());
    };
    let on_second = after_enable.iter().find(|w| w.monitor == "HEADLESS-2").ok_or("HEADLESS-2 workspace missing")?;
    assert_eq!(on_second.name, "2");
    assert!(on_second.active);

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct ScreencopyClient {
    shm: Option<wl_shm::WlShm>,
    manager: Option<ZwlrScreencopyManagerV1>,
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    offered: Option<(u32, u32, u32)>,
    buffer_done: bool,
    damage_events: u32,
    outcome: FrameOutcome,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ScreencopyClient {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "zwlr_screencopy_manager_v1" => state.manager = Some(registry.bind(name, version.min(3), qh, ())),
                "wl_output" => {
                    let idx = state.outputs.len();
                    let out = registry.bind(name, version.min(4), qh, idx);
                    state.outputs.push((out, None));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for ScreencopyClient {
    fn event(
        _state: &mut Self,
        _proxy: &wl_shm::WlShm,
        _event: wl_shm::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for ScreencopyClient {
    fn event(
        _state: &mut Self,
        _proxy: &wl_shm_pool::WlShmPool,
        _event: wl_shm_pool::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for ScreencopyClient {
    fn event(
        _state: &mut Self,
        _proxy: &wl_buffer::WlBuffer,
        _event: wl_buffer::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, usize> for ScreencopyClient {
    fn event(
        state: &mut Self,
        _proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some((_, slot)) = state.outputs.get_mut(*idx)
        {
            *slot = Some(name);
        }
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for ScreencopyClient {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrScreencopyManagerV1,
        _event: wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for ScreencopyClient {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer { width, height, stride, .. } => {
                state.offered = Some((width, height, stride));
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => state.buffer_done = true,
            zwlr_screencopy_frame_v1::Event::Damage { .. } => state.damage_events += 1,
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.outcome = FrameOutcome::Ready,
            zwlr_screencopy_frame_v1::Event::Failed => state.outcome = FrameOutcome::Failed,
            _ => {}
        }
    }
}

struct ScreencopyResult {
    width: u32,
    height: u32,
    damage_events: u32,
    pixels: Vec<u8>,
}

/// Capture an output or sub-region over `zwlr-screencopy-v1` on a worker thread with a 10 s deadline:
/// an unanswered request fails the test instead of hanging the suite.
fn screencopy_blocking(
    socket_path: &Path,
    output_name: &str,
    region: Option<(i32, i32, i32, i32)>,
    with_damage: bool,
) -> Result<ScreencopyResult, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let path = socket_path.to_path_buf();
    let target = output_name.to_owned();
    thread::spawn(move || {
        let _ = tx.send(screencopy_on_thread(&path, &target, region, with_damage));
    });
    rx.recv_timeout(Duration::from_secs(10))
        .map_err(|_| "the compositor never answered the screencopy frame within 10 s".to_owned())?
}

fn screencopy_on_thread(
    socket_path: &Path,
    output_name: &str,
    region: Option<(i32, i32, i32, i32)>,
    with_damage: bool,
) -> Result<ScreencopyResult, String> {
    use std::os::unix::fs::FileExt as _;

    let stream = UnixStream::connect(socket_path).map_err(|e| format!("connect: {e}"))?;
    let conn = Connection::from_socket(stream).map_err(|e| format!("connection: {e}"))?;
    let mut queue = conn.new_event_queue::<ScreencopyClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut sc = ScreencopyClient::default();
    queue.roundtrip(&mut sc).map_err(|e| format!("registry roundtrip: {e}"))?;
    queue.roundtrip(&mut sc).map_err(|e| format!("output roundtrip: {e}"))?;

    let output = sc
        .outputs
        .iter()
        .find(|(_, name)| name.as_deref() == Some(output_name))
        .map(|(out, _)| out.clone())
        .ok_or_else(|| format!("no wl_output named {output_name}"))?;
    let manager = sc.manager.as_ref().ok_or("missing zwlr_screencopy_manager_v1")?.clone();
    let frame = match region {
        Some((x, y, w, h)) => manager.capture_output_region(0, &output, x, y, w, h, &qh, ()),
        None => manager.capture_output(0, &output, &qh, ()),
    };
    queue.roundtrip(&mut sc).map_err(|e| format!("screencopy offer roundtrip: {e}"))?;
    let (width, height, stride) = sc.offered.ok_or("compositor offered no screencopy buffer")?;
    if !sc.buffer_done {
        return Err("compositor did not emit buffer_done on v3 screencopy".to_owned());
    }
    let byte_len = usize::try_from(stride.saturating_mul(height)).map_err(|e| format!("byte_len: {e}"))?;
    let file = tempfile::tempfile().map_err(|e| format!("screencopy tempfile: {e}"))?;
    file.set_len(u64::try_from(byte_len).map_err(|e| format!("set_len size: {e}"))?)
        .map_err(|e| format!("set_len: {e}"))?;
    let pool = sc.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        i32::try_from(byte_len).map_err(|e| format!("pool len: {e}"))?,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(
        0,
        i32::try_from(width).map_err(|e| format!("w: {e}"))?,
        i32::try_from(height).map_err(|e| format!("h: {e}"))?,
        i32::try_from(stride).map_err(|e| format!("stride: {e}"))?,
        wl_shm::Format::Xrgb8888,
        &qh,
        (),
    );
    if with_damage {
        frame.copy_with_damage(&buffer);
    } else {
        frame.copy(&buffer);
    }
    conn.flush().map_err(|e| format!("flush copy: {e}"))?;
    while sc.outcome == FrameOutcome::Waiting {
        queue.blocking_dispatch(&mut sc).map_err(|e| format!("blocking_dispatch: {e}"))?;
    }
    let mut pixels = vec![0u8; byte_len];
    file.read_exact_at(&mut pixels, 0).map_err(|e| format!("read screencopy: {e}"))?;
    frame.destroy();
    buffer.destroy();
    pool.destroy();
    if sc.outcome != FrameOutcome::Ready {
        if pixels.iter().any(|&b| b != 0) {
            return Err("screencopy failed but wrote non-zero bytes into the shm buffer".to_owned());
        }
        return Err("screencopy frame answered failed".to_owned());
    }
    Ok(ScreencopyResult { width, height, damage_events: sc.damage_events, pixels })
}

#[test]
fn screencopy_captures_whole_output_and_regions_on_idle_screen() -> TestResult {
    use std::os::unix::fs::FileExt as _;

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-screencopy";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "400x300@1"])?;
    let socket_path = runtime.join(wayland_name);
    let client = NeoDeskComp::new(&control_sock);

    // Map a window on HEADLESS-1 whose top half is vivid red (BGR 0x20, 0x30, 0xd0) and bottom half is
    // vivid blue (BGR 0xd0, 0x40, 0x10) so whole-output and sub-region captures prove exact orientation.
    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let xdg_surf = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_app_id("org.neodesk.ScreencopyTest".to_owned());
    toplevel.set_title("Two-Tone Window".to_owned());
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let (buf_w, buf_h) = (400_i32, 300_i32);
    let mut buf_bytes = Vec::with_capacity(usize::try_from(buf_w * buf_h * 4)?);
    let top_bgr = [0x20_u8, 0x30, 0xd0];
    let bot_bgr = [0xd0_u8, 0x40, 0x10];
    for y in 0..buf_h {
        let px = if y < buf_h / 2 {
            [top_bgr[0], top_bgr[1], top_bgr[2], 0xff]
        } else {
            [bot_bgr[0], bot_bgr[1], bot_bgr[2], 0xff]
        };
        for _ in 0..buf_w {
            buf_bytes.extend_from_slice(&px);
        }
    }
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(buf_bytes.len())?)?;
    file.write_all_at(&buf_bytes, 0)?;
    let pool = proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        i32::try_from(buf_bytes.len())?,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(0, buf_w, buf_h, buf_w * 4, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;
    let (wx, wy, _ww, _wh) = frame_of(&client, "Two-Tone Window")?;
    let (ww, wh) = (buf_w, buf_h);

    // Let the compositor go completely idle (zero client traffic) before requesting screenshots.
    thread::sleep(Duration::from_millis(100));

    // 1. Whole-output capture on HEADLESS-1 using blocking_dispatch (never sends extra Wayland requests).
    let whole = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)?;
    assert_eq!((whole.width, whole.height), (1280, 800));
    let sample = |shot: &ScreencopyResult, x: i32, y: i32| -> [u8; 3] {
        let idx = (usize::try_from(y).unwrap_or(0) * usize::try_from(shot.width).unwrap_or(0)
            + usize::try_from(x).unwrap_or(0))
            * 4;
        [shot.pixels[idx], shot.pixels[idx + 1], shot.pixels[idx + 2]]
    };
    assert_eq!(sample(&whole, wx + ww / 2, wy + wh / 4), top_bgr, "top half of HEADLESS-1 matches window top colour");
    assert_eq!(
        sample(&whole, wx + ww / 2, wy + (3 * wh) / 4),
        bot_bgr,
        "bottom half of HEADLESS-1 matches window bottom colour"
    );

    // 2. Sub-region capture of the bottom half with copy_with_damage: verifies damage event and Y orientation.
    let bot_region = screencopy_blocking(&socket_path, "HEADLESS-1", Some((wx + 20, wy + wh / 2 + 20, 80, 60)), true)?;
    assert_eq!((bot_region.width, bot_region.height), (80, 60));
    assert!(bot_region.damage_events >= 1, "copy_with_damage must emit at least one damage event before ready");
    assert_eq!(sample(&bot_region, 40, 30), bot_bgr, "bottom sub-region captures bottom-half blue pixels");

    // 3. Sub-region capture of the top half with plain copy.
    let top_region = screencopy_blocking(&socket_path, "HEADLESS-1", Some((wx + 20, wy + 20, 80, 60)), false)?;
    assert_eq!((top_region.width, top_region.height), (80, 60));
    assert_eq!(sample(&top_region, 40, 30), top_bgr, "top sub-region captures top-half red pixels");

    // 4. Second output (HEADLESS-2, 400x300) captures at its own dimensions without HEADLESS-1's window pixels.
    let second = screencopy_blocking(&socket_path, "HEADLESS-2", None, false)?;
    assert_eq!((second.width, second.height), (400, 300));
    let second_center = sample(&second, 200, 150);
    assert_ne!(second_center, top_bgr, "HEADLESS-2 must not show HEADLESS-1's top colour");
    assert_ne!(second_center, bot_bgr, "HEADLESS-2 must not show HEADLESS-1's bottom colour");

    // 5. Empty/zero region fails immediately instead of hanging or fabricating pixels.
    let empty_err = screencopy_blocking(&socket_path, "HEADLESS-1", Some((10, 10, 0, 0)), false)
        .err()
        .ok_or("empty region must fail")?;
    assert!(empty_err.contains("answered failed"), "expected immediate failure on empty region, got: {empty_err}");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Where the point `(x, y)` of the upright picture (`width` x `height`) is on the panel of a monitor that is turned
/// by `transform` (a `wl_output` number): counterclockwise, mirrored left to right before that from 4 on.
fn on_the_panel(transform: i64, (x, y): (i32, i32), (width, height): (i32, i32)) -> (i32, i32) {
    let (right, below) = (width - 1 - x, height - 1 - y);
    match transform {
        1 => (y, right),
        2 => (right, below),
        3 => (below, x),
        4 => (right, y),
        5 => (y, x),
        6 => (x, below),
        7 => (below, right),
        _ => (x, y),
    }
}

#[test]
fn screencopy_of_a_turned_monitor_is_complete_and_turned_with_it() -> TestResult {
    use std::os::fd::AsFd as _;
    use std::os::unix::fs::FileExt as _;

    const GREEN: [u8; 4] = [0x30, 0xc0, 0x20, 0xff]; // blue, green, red
    const MODE: (i32, i32) = (1280, 800);

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-screencopy-turned";
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let socket_path = runtime.join(wayland_name);
    let client = NeoDeskComp::new(&control_sock);

    // A small green panel near the bottom right corner of the upright picture: 100 x 40, 60 and 20 from the edges.
    let conn = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue = conn.new_event_queue::<OverlayFocusClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut lc = OverlayFocusClient::default();
    queue.roundtrip(&mut lc)?;
    let surface = lc.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let shell = lc.layer_shell.as_ref().ok_or("missing zwlr_layer_shell_v1")?;
    let top = zwlr_layer_shell_v1::Layer::Top;
    let layer = shell.get_layer_surface(&surface, None, top, "corner".to_owned(), &qh, ());
    layer.set_anchor(zwlr_layer_surface_v1::Anchor::Bottom | zwlr_layer_surface_v1::Anchor::Right);
    layer.set_size(100, 40);
    layer.set_margin(0, 60, 20, 0);
    surface.commit();
    queue.roundtrip(&mut lc)?;
    let file = tempfile::tempfile()?;
    file.write_all_at(&GREEN.repeat(100 * 40), 0)?;
    let pool = lc.shm.as_ref().ok_or("missing wl_shm")?.create_pool(file.as_fd(), 100 * 40 * 4, &qh, ());
    let buffer = pool.create_buffer(0, 100, 40, 400, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut lc)?;

    let green = |shot: &ScreencopyResult, (x, y): (i32, i32)| -> Result<bool, Box<dyn Error>> {
        let at = (usize::try_from(y)? * usize::try_from(shot.width)? + usize::try_from(x)?) * 4;
        Ok(shot.pixels[at..at + 3] == GREEN[..3])
    };
    for transform in 0..8_i64 {
        client.configure_monitor(&headless_1(|m| m.transform = Some(transform)))?;
        let upright = if transform % 2 == 0 { MODE } else { (MODE.1, MODE.0) };
        let (left, top) = (upright.0 - 160, upright.1 - 60); // of the green panel
        let whole = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)?;
        assert_eq!((whole.width, whole.height), (1280, 800), "the panel's own pixels, transform {transform}");
        for (point, inside) in [
            ((left, top), true),
            ((left + 99, top), true),
            ((left, top + 39), true),
            ((left + 99, top + 39), true),
            ((left - 1, top), false),
            ((left, top - 1), false),
            ((left + 100, top + 39), false),
            ((left + 99, top + 40), false),
        ] {
            let found = green(&whole, on_the_panel(transform, point, upright))?;
            assert_eq!(found, inside, "transform {transform}, {point:?} of the upright picture {upright:?}");
        }
        // The left half of the green panel with as much of what is left of it: green on the side that was right.
        let part = screencopy_blocking(&socket_path, "HEADLESS-1", Some((left - 50, top, 100, 40)), false)?;
        let size = if transform % 2 == 0 { (100, 40) } else { (40, 100) };
        assert_eq!((part.width, part.height), size, "a region, transform {transform}");
        for (point, inside) in [((49, 0), false), ((50, 0), true), ((49, 39), false), ((99, 39), true)] {
            let found = green(&part, on_the_panel(transform, point, (100, 40)))?;
            assert_eq!(found, inside, "transform {transform}, {point:?} of the region");
        }
    }

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn locked_session_refuses_window_and_output_captures_immediately() -> TestResult {
    use std::os::unix::fs::FileExt as _;

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-capture-lock";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let socket_path = runtime.join(wayland_name);
    let client = NeoDeskComp::new(&control_sock);

    // Map a window filled with vivid non-zero pixels so any leak while locked would stand out immediately.
    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let xdg_surf = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_app_id("org.neodesk.SecretWindow".to_owned());
    toplevel.set_title("Secret Window".to_owned());
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let (buf_w, buf_h) = (200_i32, 160_i32);
    let secret_bgr = [0x44_u8, 0xaa, 0xee];
    let mut buf_bytes = Vec::with_capacity(usize::try_from(buf_w * buf_h * 4)?);
    for _ in 0..buf_w * buf_h {
        buf_bytes.extend_from_slice(&[secret_bgr[0], secret_bgr[1], secret_bgr[2], 0xff]);
    }
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(buf_bytes.len())?)?;
    file.write_all_at(&buf_bytes, 0)?;
    let pool = proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        i32::try_from(buf_bytes.len())?,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(0, buf_w, buf_h, buf_w * 4, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;
    let (wx, wy, _ww, _wh) = frame_of(&client, "Secret Window")?;
    let (ww, wh) = (buf_w, buf_h);

    let stable_id = client.wire_windows()?[0].stable_id.clone();

    // Baseline before locking: both window capture and output screencopy succeed with the secret pixels.
    let pre_win = capture_window_blocking(&socket_path, &stable_id)?;
    assert_eq!(&pre_win[0..3], &secret_bgr);
    let pre_out = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)?;
    let center_idx =
        (usize::try_from(wy + wh / 2)? * usize::try_from(pre_out.width)? + usize::try_from(wx + ww / 2)?) * 4;
    assert_eq!(&pre_out.pixels[center_idx..center_idx + 3], &secret_bgr);

    // Lock the session over ext-session-lock-v1.
    let lock = proto.lock_mgr.as_ref().ok_or("missing ext_session_lock_manager_v1")?.lock(&qh, ());
    let lock_surface_wl = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let out = proto.output.as_ref().ok_or("missing wl_output")?;
    let _lock_surface = lock.get_lock_surface(&lock_surface_wl, out, &qh, ());
    queue.roundtrip(&mut proto)?;
    assert!(proto.locked_count > 0, "session lock confirmed");

    // While locked, BOTH window capture AND output screencopy must fail immediately with zero pixel leak.
    let win_err =
        capture_window_blocking(&socket_path, &stable_id).err().ok_or("window capture must fail while locked")?;
    assert!(win_err.contains("answered failed"), "expected window capture failure while locked, got: {win_err}");

    let out_err = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)
        .err()
        .ok_or("output screencopy must fail while locked")?;
    assert!(out_err.contains("answered failed"), "expected output screencopy failure while locked, got: {out_err}");

    // Unlock and confirm output screencopy works again.
    lock.unlock_and_destroy();
    queue.roundtrip(&mut proto)?;
    let post_out = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)?;
    assert_eq!(&post_out.pixels[center_idx..center_idx + 3], &secret_bgr);

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct LockMultiMonitorClient {
    compositor: Option<wl_compositor::WlCompositor>,
    lock_mgr: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    frac_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    locked: bool,
    surface_enters: Vec<(u32, String)>,
    scales: Vec<(u32, u32)>,
    focused_surface_id: Option<u32>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(5), qh, ())),
                "ext_session_lock_manager_v1" => state.lock_mgr = Some(registry.bind(name, 1, qh, ())),
                "wp_fractional_scale_manager_v1" => state.frac_mgr = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => state.seat = Some(registry.bind(name, version.min(5), qh, ())),
                "wl_output" => {
                    let idx = state.outputs.len();
                    let out = registry.bind(name, version.min(4), qh, idx);
                    state.outputs.push((out, None));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for LockMultiMonitorClient {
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

impl Dispatch<wl_seat::WlSeat, ()> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { .. } = event
            && state.keyboard.is_none()
        {
            state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Enter { surface, .. } = event {
            state.focused_surface_id = Some(surface.id().protocol_id());
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some((_, slot)) = state.outputs.get_mut(*idx)
        {
            *slot = Some(name);
        }
    }
}

impl Dispatch<wl_surface::WlSurface, u32> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { output } = event
            && let Some(name) = state.outputs.iter().find(|(o, _)| o == &output).and_then(|(_, n)| n.clone())
        {
            state.surface_enters.push((*tag, name));
        }
    }
}

impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for LockMultiMonitorClient {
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

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Locked) {
            state.locked = true;
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for LockMultiMonitorClient {
    fn event(
        _: &mut Self,
        ls: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, .. } = event {
            ls.ack_configure(serial);
        }
    }
}

impl Dispatch<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, ()> for LockMultiMonitorClient {
    fn event(
        _: &mut Self,
        _: &wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        _: wp_fractional_scale_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, u32> for LockMultiMonitorClient {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        tag: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.scales.push((*tag, scale));
        }
    }
}

#[test]
fn primary_display_persists_and_lock_surfaces_receive_per_output_scale_and_primary_focus() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-primary-lock";

    // HEADLESS-1 at 1280x800@2x and HEADLESS-2 at 3440x1440@1x.
    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "2", &["--output", "3440x1440@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    // Without an eDP-* panel or explicit preference, largest monitor (HEADLESS-2) defaults to primary.
    let initial = client.monitors()?;
    assert!(initial.iter().find(|m| m.name == "HEADLESS-2").ok_or("m2")?.primary);
    assert!(!initial.iter().find(|m| m.name == "HEADLESS-1").ok_or("m1")?.primary);

    // Mark HEADLESS-1 explicitly as primary -> persists in monitors.json.
    client.configure_monitor(&MonitorConfig {
        name: "HEADLESS-1".to_owned(),
        enabled: true,
        mode: None,
        position: None,
        scale: None,
        transform: None,
        vrr: None,
        mirror_of: None,
        primary: Some(true),
    })?;
    let after = client.monitors()?;
    assert!(after.iter().find(|m| m.name == "HEADLESS-1").ok_or("m1")?.primary);
    assert!(!after.iter().find(|m| m.name == "HEADLESS-2").ok_or("m2")?.primary);

    // Disabled monitor cannot be marked primary.
    let bad = client.configure_monitor(&MonitorConfig {
        name: "HEADLESS-2".to_owned(),
        enabled: false,
        mode: None,
        position: None,
        scale: None,
        transform: None,
        vrr: None,
        mirror_of: None,
        primary: Some(true),
    });
    assert!(bad.unwrap_err().0.contains("primary"));

    // Lock the session and create lock surfaces for HEADLESS-1 (primary, 2x) FIRST and HEADLESS-2 (secondary, 1x) SECOND.
    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<LockMultiMonitorClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut lc = LockMultiMonitorClient::default();
    queue.roundtrip(&mut lc)?;
    queue.roundtrip(&mut lc)?;

    let out1 = lc.outputs.iter().find(|(_, n)| n.as_deref() == Some("HEADLESS-1")).ok_or("out1")?.0.clone();
    let out2 = lc.outputs.iter().find(|(_, n)| n.as_deref() == Some("HEADLESS-2")).ok_or("out2")?.0.clone();
    let comp = lc.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let frac = lc.frac_mgr.as_ref().ok_or("missing wp_fractional_scale_manager_v1")?.clone();
    let lock = lc.lock_mgr.as_ref().ok_or("missing ext_session_lock_manager_v1")?.lock(&qh, ());

    let s1 = comp.create_surface(&qh, 1);
    let _fs1 = frac.get_fractional_scale(&s1, &qh, 1);
    let _ls1 = lock.get_lock_surface(&s1, &out1, &qh, ());
    queue.roundtrip(&mut lc)?;

    let s2 = comp.create_surface(&qh, 2);
    let _fs2 = frac.get_fractional_scale(&s2, &qh, 2);
    let _ls2 = lock.get_lock_surface(&s2, &out2, &qh, ());
    queue.roundtrip(&mut lc)?;
    assert!(lc.locked, "session lock confirmed");

    // Each lock surface must enter its own wl_output and receive its own output's fractional scale.
    assert!(
        lc.surface_enters.iter().any(|(tag, name)| *tag == 1 && name == "HEADLESS-1"),
        "lock surface 1 must enter HEADLESS-1: {:?}",
        lc.surface_enters
    );
    assert!(
        lc.surface_enters.iter().any(|(tag, name)| *tag == 2 && name == "HEADLESS-2"),
        "lock surface 2 must enter HEADLESS-2: {:?}",
        lc.surface_enters
    );
    let last_scale = |tag: u32| lc.scales.iter().rev().find(|(t, _)| *t == tag).map(|(_, v)| *v);
    assert_eq!(last_scale(1), Some(240), "HEADLESS-1 lock surface gets 2.0x (240/120): {:?}", lc.scales);
    assert_eq!(last_scale(2), Some(120), "HEADLESS-2 lock surface gets 1.0x (120/120): {:?}", lc.scales);

    // Keyboard focus must stay on HEADLESS-1 (primary), NOT stolen by HEADLESS-2 registered second!
    assert_eq!(
        lc.focused_surface_id,
        Some(s1.id().protocol_id()),
        "primary monitor lock surface must keep keyboard focus"
    );

    lock.unlock_and_destroy();
    queue.roundtrip(&mut lc)?;
    client.exit_session()?;
    assert!(guard.child.wait()?.success());

    // Restart with the same state_home and verify HEADLESS-1 remains primary.
    let (mut guard2, control_sock2, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        "wayland-neodesk-primary-lock-2",
        "2",
        &["--output", "3440x1440@1"],
    )?;
    let client2 = NeoDeskComp::new(&control_sock2);
    let reloaded = client2.monitors()?;
    assert!(reloaded.iter().find(|m| m.name == "HEADLESS-1").ok_or("reloaded m1")?.primary);
    assert!(!reloaded.iter().find(|m| m.name == "HEADLESS-2").ok_or("reloaded m2")?.primary);
    client2.exit_session()?;
    assert!(guard2.child.wait()?.success());
    Ok(())
}

#[test]
fn greeter_mode_exits_cleanly_when_greeter_command_finishes() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config_home)?;
    std::fs::create_dir_all(&state_home)?;
    let control_sock = runtime.join("neodesk-comp.sock");
    let events_sock = runtime.join("neodesk-comp-events.sock");
    let marker = tmp.path().join("greeter-ran");

    let mut child = Command::new(env!("CARGO_BIN_EXE_neodesk-comp"))
        .args([
            "--headless",
            "--greeter",
            "--socket",
            "wayland-neodesk-greeter-test",
            "--ipc-socket",
            control_sock.to_str().ok_or("control_sock")?,
            "--events-socket",
            events_sock.to_str().ok_or("events_sock")?,
            "--",
            "/bin/sh",
            "-c",
            &format!("printf '%s' \"$WAYLAND_DISPLAY\" > '{}'", marker.display()),
        ])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_CONFIG_HOME", &config_home)
        .env("XDG_STATE_HOME", &state_home)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            assert!(status.success(), "greeter-mode compositor must exit cleanly with 0, got {status}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("greeter-mode compositor did not exit after greeter command finished".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&marker)?, "wayland-neodesk-greeter-test");
    Ok(())
}

#[test]
fn mirror_displays_resolves_root_chain_rejects_cycles_promotes_on_disable_and_reloads_input() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config_home)?;
    std::fs::create_dir_all(&state_home)?;

    let (mut guard, control_sock, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        "wayland-neodesk-mirror-1",
        "1",
        &["--output", "1920x1080@1", "--output", "1600x900@1"],
    )?;
    let client = NeoDeskComp::new(&control_sock);

    let base = |name: &str, mirror_of: Option<&str>| MonitorConfig {
        name: name.to_owned(),
        enabled: true,
        mode: None,
        position: None,
        scale: None,
        transform: None,
        vrr: None,
        mirror_of: mirror_of.map(str::to_owned),
        primary: None,
    };

    // 1. Mirror HEADLESS-2 -> HEADLESS-1.
    client.configure_monitor(&base("HEADLESS-2", Some("HEADLESS-1")))?;
    let mons = client.monitors()?;
    assert_eq!(mons.iter().find(|m| m.name == "HEADLESS-2").and_then(|m| m.mirror_of.as_deref()), Some("HEADLESS-1"));

    // 2. Mirror HEADLESS-3 -> HEADLESS-2: mirror-of-mirror resolves directly to root HEADLESS-1.
    client.configure_monitor(&base("HEADLESS-3", Some("HEADLESS-2")))?;
    let mons = client.monitors()?;
    assert_eq!(mons.iter().find(|m| m.name == "HEADLESS-3").and_then(|m| m.mirror_of.as_deref()), Some("HEADLESS-1"));

    // 3. Reject cycle / leaving zero independent displays when trying to mirror HEADLESS-1 onto HEADLESS-2.
    assert!(client.configure_monitor(&base("HEADLESS-1", Some("HEADLESS-2"))).is_err());
    assert!(client.configure_monitor(&base("HEADLESS-1", Some("HEADLESS-1"))).is_err());

    // 4. Disabling mirror source HEADLESS-1 promotes HEADLESS-2 & HEADLESS-3 back to independent displays.
    let mut disable_src = base("HEADLESS-1", None);
    disable_src.enabled = false;
    client.configure_monitor(&disable_src)?;
    let after_disable = client.monitors()?;
    assert!(after_disable.iter().find(|m| m.name == "HEADLESS-2").and_then(|m| m.mirror_of.as_deref()).is_none());
    assert!(after_disable.iter().find(|m| m.name == "HEADLESS-3").and_then(|m| m.mirror_of.as_deref()).is_none());

    // 5. Re-enable HEADLESS-1 and verify live ReloadConfig accepts persisted input preferences JSON.
    client.configure_monitor(&base("HEADLESS-1", None))?;
    client.configure_monitor(&base("HEADLESS-2", Some("HEADLESS-1")))?;
    let settings_dir = state_home.join("neodesk");
    std::fs::create_dir_all(&settings_dir)?;
    std::fs::write(
        settings_dir.join("hyprland-settings.json"),
        r#"{"config":{"input":{"sensitivity":0.4,"accel_profile":"flat","touchpad":{"tap_to_click":false,"natural_scroll":false,"disable_while_typing":true}}}}"#,
    )?;
    client.reload_config()?;

    client.exit_session()?;
    assert!(guard.child.wait()?.success());

    // 6. Restart with same state_home and verify HEADLESS-2 still mirrors HEADLESS-1.
    let (mut guard2, control_sock2, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        "wayland-neodesk-mirror-2",
        "2",
        &["--output", "1920x1080@1", "--output", "1600x900@1"],
    )?;
    let client2 = NeoDeskComp::new(&control_sock2);
    let reloaded = client2.monitors()?;
    assert_eq!(
        reloaded.iter().find(|m| m.name == "HEADLESS-2").and_then(|m| m.mirror_of.as_deref()),
        Some("HEADLESS-1")
    );
    client2.exit_session()?;
    assert!(guard2.child.wait()?.success());
    Ok(())
}

#[test]
fn oversized_window_never_bleeds_onto_adjacent_monitor() -> TestResult {
    use std::os::unix::fs::FileExt as _;

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-no-bleed";

    let (mut guard, control_sock, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        wayland_name,
        "1",
        &["--output", "400x300@1", "--output", "400x300@1"],
    )?;
    let socket_path = runtime.join(wayland_name);
    let client = NeoDeskComp::new(&control_sock);

    // Map a window on HEADLESS-1 (workspace 1) that ignores configure size and commits an 800x300 bright
    // magenta buffer (spanning 400 px past the right edge of HEADLESS-1 into HEADLESS-2's coordinate space).
    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let surface = proto.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let xdg_surf = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_app_id("org.neodesk.OversizedTest".to_owned());
    toplevel.set_title("Oversized Client".to_owned());
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let (buf_w, buf_h) = (800_i32, 300_i32);
    let magenta = [0xff_u8, 0x00, 0xff, 0xff]; // BGRX bright magenta
    let mut buf_bytes = Vec::with_capacity(usize::try_from(buf_w * buf_h * 4)?);
    for _ in 0..(buf_w * buf_h) {
        buf_bytes.extend_from_slice(&magenta);
    }
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(buf_bytes.len())?)?;
    file.write_all_at(&buf_bytes, 0)?;
    let pool = proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(
        std::os::fd::AsFd::as_fd(&file),
        i32::try_from(buf_bytes.len())?,
        &qh,
        (),
    );
    let buffer = pool.create_buffer(0, buf_w, buf_h, buf_w * 4, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;
    let _ = frame_of(&client, "Oversized Client")?;
    thread::sleep(Duration::from_millis(80));

    let mon1 = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)?;
    let mon2 = screencopy_blocking(&socket_path, "HEADLESS-2", None, false)?;

    let has_magenta = |shot: &ScreencopyResult| -> bool {
        shot.pixels.as_chunks::<4>().0.iter().any(|px| px[0] > 240 && px[1] < 15 && px[2] > 240)
    };
    assert!(has_magenta(&mon1), "HEADLESS-1 should display its own workspace-1 window");
    assert!(
        !has_magenta(&mon2),
        "HEADLESS-2 (workspace 2) must NEVER render a single pixel of HEADLESS-1's oversized window"
    );

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn fixed_size_dialogs_and_tiny_helper_windows_preserve_geometry() -> TestResult {
    use std::os::unix::fs::FileExt as _;

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-fixed-size";

    // Single 1280x800@1 monitor.
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let socket_path = runtime.join(wayland_name);
    let client = NeoDeskComp::new(&control_sock);

    // 1. Fixed-size dialog (like Rufus 490x515): must be configured at (490, 515), never stretched to 1268x788.
    let s_fixed = UnixStream::connect(&socket_path)?;
    let c_fixed = Connection::from_socket(s_fixed)?;
    let mut q_fixed = c_fixed.new_event_queue::<ProtoClient>();
    let qh_f = q_fixed.handle();
    let _rf = c_fixed.display().get_registry(&qh_f, ());
    let mut pf = ProtoClient::default();
    q_fixed.roundtrip(&mut pf)?;

    let surf_f = pf.compositor.as_ref().ok_or("compositor")?.create_surface(&qh_f, ());
    let xdg_f = pf.xdg_wm_base.as_ref().ok_or("xdg_wm_base")?.get_xdg_surface(&surf_f, &qh_f, ());
    let top_f = xdg_f.get_toplevel(&qh_f, ());
    top_f.set_app_id("rufus.exe".to_owned());
    top_f.set_title("Fixed Dialog".to_owned());
    top_f.set_min_size(490, 515);
    top_f.set_max_size(490, 515);
    surf_f.commit();
    q_fixed.roundtrip(&mut pf)?;
    assert_eq!(pf.last_configure_size, (490, 515), "initial configure must honour fixed max_size");

    // 2. Dynamic expansion (e.g. clicking 'Show advanced properties' -> 490x580): compositor re-configures to 490x580.
    top_f.set_min_size(490, 580);
    top_f.set_max_size(490, 580);
    surf_f.commit();
    q_fixed.roundtrip(&mut pf)?;
    assert_eq!(pf.last_configure_size, (490, 580), "updated min/max size must trigger relayout");

    // 3. Opening and closing a sibling dialog (like 'Open') must NEVER stretch Fixed Dialog past 490x580.
    let s_sib = UnixStream::connect(&socket_path)?;
    let c_sib = Connection::from_socket(s_sib)?;
    let mut q_sib = c_sib.new_event_queue::<ProtoClient>();
    let qh_s = q_sib.handle();
    let _rs = c_sib.display().get_registry(&qh_s, ());
    let mut ps = ProtoClient::default();
    q_sib.roundtrip(&mut ps)?;
    let surf_s = ps.compositor.as_ref().ok_or("compositor")?.create_surface(&qh_s, ());
    let xdg_s = ps.xdg_wm_base.as_ref().ok_or("xdg_wm_base")?.get_xdg_surface(&surf_s, &qh_s, ());
    let top_s = xdg_s.get_toplevel(&qh_s, ());
    top_s.set_title("Open File".to_owned());
    surf_s.commit();
    q_sib.roundtrip(&mut ps)?;
    q_fixed.roundtrip(&mut pf)?;
    assert_eq!(pf.last_configure_size, (490, 580), "fixed dialog stays 490x580 while sibling is open");

    top_s.destroy();
    xdg_s.destroy();
    surf_s.destroy();
    q_sib.roundtrip(&mut ps)?;
    q_fixed.roundtrip(&mut pf)?;
    assert_eq!(pf.last_configure_size, (490, 580), "fixed dialog stays 490x580 after sibling closes");

    // 4. Tiny 1x1 auxiliary helper surface (like WiX Burn hidden window) must NOT steal a tile cell from a resizable app.
    let s_main = UnixStream::connect(&socket_path)?;
    let c_main = Connection::from_socket(s_main)?;
    let mut q_main = c_main.new_event_queue::<ProtoClient>();
    let qh_m = q_main.handle();
    let _rm = c_main.display().get_registry(&qh_m, ());
    let mut pm = ProtoClient::default();
    q_main.roundtrip(&mut pm)?;
    let surf_m = pm.compositor.as_ref().ok_or("compositor")?.create_surface(&qh_m, ());
    let xdg_m = pm.xdg_wm_base.as_ref().ok_or("xdg_wm_base")?.get_xdg_surface(&surf_m, &qh_m, ());
    let top_m = xdg_m.get_toplevel(&qh_m, ());
    top_m.set_title("Resizable Main".to_owned());
    surf_m.commit();
    q_main.roundtrip(&mut pm)?;
    let size_before_tiny = pm.last_configure_size;

    let s_tiny = UnixStream::connect(&socket_path)?;
    let c_tiny = Connection::from_socket(s_tiny)?;
    let mut q_tiny = c_tiny.new_event_queue::<ProtoClient>();
    let qh_t = q_tiny.handle();
    let _rt = c_tiny.display().get_registry(&qh_t, ());
    let mut pt = ProtoClient::default();
    q_tiny.roundtrip(&mut pt)?;
    let surf_t = pt.compositor.as_ref().ok_or("compositor")?.create_surface(&qh_t, ());
    let xdg_t = pt.xdg_wm_base.as_ref().ok_or("xdg_wm_base")?.get_xdg_surface(&surf_t, &qh_t, ());
    let top_t = xdg_t.get_toplevel(&qh_t, ());
    top_t.set_title(String::new());
    surf_t.commit();
    q_tiny.roundtrip(&mut pt)?;
    let file = tempfile::tempfile()?;
    file.set_len(4)?;
    file.write_all_at(&[0_u8; 4], 0)?;
    let pool = pt.shm.as_ref().ok_or("shm")?.create_pool(std::os::fd::AsFd::as_fd(&file), 4, &qh_t, ());
    let buf = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &qh_t, ());
    surf_t.attach(Some(&buf), 0, 0);
    surf_t.commit();
    q_tiny.roundtrip(&mut pt)?;
    q_main.roundtrip(&mut pm)?;
    assert_eq!(pm.last_configure_size, size_before_tiny, "1x1 helper window must not shrink tiled windows");

    // The desktop hears that it is a helper: the end of the session doesn't wait for a window that nobody sees.
    let helpers: Vec<_> = client.wire_windows()?.into_iter().filter(|w| w.auxiliary).map(|w| w.title).collect();
    assert_eq!(helpers, [""], "only the helper is one");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct PointerCoordClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The surface that has the keyboard.
    keyboard_focus: Option<wayland_client::backend::ObjectId>,
    xdg_wm_base: Option<xdg_wm_base::XdgWmBase>,
    vptr_mgr: Option<ZwlrVirtualPointerManagerV1>,
    last_pointer_surface: Option<wayland_client::backend::ObjectId>,
    last_pointer_coords: Option<(f64, f64)>,
    popup_configures: Vec<(wayland_client::backend::ObjectId, i32, i32, i32, i32)>,
    popups_done: Vec<wayland_client::backend::ObjectId>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    motions: usize,
    /// Mouse buttons that were pressed (true) or let go.
    buttons: Vec<(u32, bool)>,
    outputs: Vec<wl_output::WlOutput>,
    power_mgr: Option<ZwlrOutputPowerManagerV1>,
    /// Whether each of the outputs is on, as far as the app was told.
    powered: Vec<Option<bool>>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for PointerCoordClient {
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
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, version.min(7), qh, ());
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.seat = Some(seat);
                }
                "xdg_wm_base" => state.xdg_wm_base = Some(registry.bind(name, version.min(5), qh, ())),
                "zwlr_virtual_pointer_manager_v1" => state.vptr_mgr = Some(registry.bind(name, version.min(2), qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, version.min(4), qh, ())),
                "wl_output" => state.outputs.push(registry.bind(name, 1, qh, ())),
                "zwlr_output_power_manager_v1" => state.power_mgr = Some(registry.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for PointerCoordClient {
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
impl Dispatch<ZwlrOutputPowerManagerV1, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputPowerManagerV1,
        _: <ZwlrOutputPowerManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrOutputPowerV1, usize> for PointerCoordClient {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        which: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_power_v1::Event::Mode { mode } = event {
            state.powered[*which] = Some(mode == wayland_client::WEnum::Value(zwlr_output_power_v1::Mode::On));
        }
    }
}
impl Dispatch<wl_compositor::WlCompositor, ()> for PointerCoordClient {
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
impl Dispatch<wl_region::WlRegion, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &wl_region::WlRegion,
        _: wl_region::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_shm::WlShm, ()> for PointerCoordClient {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for PointerCoordClient {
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
impl Dispatch<wl_seat::WlSeat, ()> for PointerCoordClient {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for PointerCoordClient {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => state.keyboard_focus = Some(surface.id()),
            wl_keyboard::Event::Leave { .. } => state.keyboard_focus = None,
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for PointerCoordClient {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { surface, surface_x, surface_y, .. } => {
                state.last_pointer_surface = Some(surface.id());
                state.last_pointer_coords = Some((surface_x, surface_y));
            }
            wl_pointer::Event::Leave { .. } => {
                state.last_pointer_surface = None;
                state.last_pointer_coords = None;
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                state.last_pointer_coords = Some((surface_x, surface_y));
                state.motions += 1;
            }
            wl_pointer::Event::Button { button, state: step, .. } => {
                state.buttons.push((button, step == wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed)));
            }
            _ => {}
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            answer_ping(wm, serial, conn);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        s: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            s.ack_configure(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        _: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_positioner::XdgPositioner, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &xdg_positioner::XdgPositioner,
        _: xdg_positioner::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_popup::XdgPopup, ()> for PointerCoordClient {
    fn event(
        state: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => {
                state.popup_configures.push((popup.id(), x, y, width, height));
            }
            xdg_popup::Event::PopupDone => state.popups_done.push(popup.id()),
            _ => {}
        }
    }
}
impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
        }
    }
}
impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrVirtualPointerV1, ()> for PointerCoordClient {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// An app with a window and menus, each in one color, and a pointer of its own.
struct MenuApp {
    state: PointerCoordClient,
    queue: EventQueue<PointerCoordClient>,
    pointer: ZwlrVirtualPointerV1,
    surface: wl_surface::WlSurface,
    window: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    files: Vec<tempfile::NamedTempFile>,
}

type Menu = (wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_popup::XdgPopup);
type Panel = (wl_surface::WlSurface, zwlr_layer_surface_v1::ZwlrLayerSurfaceV1);

/// What a menu belongs to.
#[derive(Clone, Copy)]
enum MenuOf<'a> {
    Window,
    Menu(&'a Menu),
    Panel(&'a zwlr_layer_surface_v1::ZwlrLayerSurfaceV1),
}

impl MenuApp {
    fn open(socket: &Path, title: &str, size: (i32, i32), bgra: [u8; 4]) -> Result<Self, Box<dyn Error>> {
        Self::open_as(socket, title, size, bgra, |_| {})
    }

    /// Open with what `asks` asks for before the window shows, like a game that starts fullscreen.
    fn open_as(
        socket: &Path,
        title: &str,
        size: (i32, i32),
        bgra: [u8; 4],
        asks: impl FnOnce(&xdg_toplevel::XdgToplevel),
    ) -> Result<Self, Box<dyn Error>> {
        let conn = Connection::from_socket(UnixStream::connect(socket)?)?;
        let mut queue = conn.new_event_queue::<PointerCoordClient>();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = PointerCoordClient::default();
        queue.roundtrip(&mut state)?;
        let pointer = state.vptr_mgr.as_ref().ok_or("no virtual pointer")?.create_virtual_pointer(None, &qh, ());
        let surface = state.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
        let window = state.xdg_wm_base.as_ref().ok_or("no xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
        let toplevel = window.get_toplevel(&qh, ());
        toplevel.set_app_id(format!("org.neodesk.{title}"));
        toplevel.set_title(title.to_owned());
        asks(&toplevel);
        surface.commit();
        queue.roundtrip(&mut state)?;
        let mut app = Self { state, queue, pointer, surface: surface.clone(), window, toplevel, files: Vec::new() };
        app.show(&surface, size, bgra)?;
        Ok(app)
    }

    /// Open a dialog of the window, in one color and with a fixed size.
    fn dialog(
        &mut self,
        (w, h): (i32, i32),
        bgra: [u8; 4],
    ) -> Result<(wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel), Box<dyn Error>> {
        let qh = self.queue.handle();
        let surface = self.state.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
        let window = self.state.xdg_wm_base.as_ref().ok_or("no xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
        let toplevel = window.get_toplevel(&qh, ());
        toplevel.set_parent(Some(&self.toplevel));
        toplevel.set_min_size(w, h);
        toplevel.set_max_size(w, h);
        surface.commit();
        self.queue.roundtrip(&mut self.state)?;
        self.show(&surface, (w, h), bgra)?;
        Ok((surface, window, toplevel))
    }

    /// Fill `surface` with one color.
    fn show(&mut self, surface: &wl_surface::WlSurface, (w, h): (i32, i32), bgra: [u8; 4]) -> TestResult {
        let qh = self.queue.handle();
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), bgra.repeat(usize::try_from(w * h)?))?;
        let shm = self.state.shm.as_ref().ok_or("no wl_shm")?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(file.as_file()), w * h * 4, &qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.files.push(file);
        self.queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    /// Open a 160x120 menu at `(x, y)` of `parent`.
    fn menu(
        &mut self,
        parent: MenuOf<'_>,
        (x, y): (i32, i32),
        bgra: [u8; 4],
        grab: bool,
    ) -> Result<Menu, Box<dyn Error>> {
        let qh = self.queue.handle();
        let xdg = self.state.xdg_wm_base.clone().ok_or("no xdg_wm_base")?;
        let positioner = xdg.create_positioner(&qh, ());
        positioner.set_size(160, 120);
        positioner.set_anchor_rect(x, y, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let surface = self.state.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
        let xdg_surface = xdg.get_xdg_surface(&surface, &qh, ());
        let above = match parent {
            MenuOf::Window => Some(&self.window),
            MenuOf::Menu(menu) => Some(&menu.1),
            MenuOf::Panel(_) => None,
        };
        let popup = xdg_surface.get_popup(above, &positioner, &qh, ());
        if let MenuOf::Panel(panel) = parent {
            panel.get_popup(&popup);
        }
        if grab {
            popup.grab(self.state.seat.as_ref().ok_or("no wl_seat")?, 1);
        }
        surface.commit();
        self.queue.roundtrip(&mut self.state)?;
        self.show(&surface, (160, 120), bgra)?;
        Ok((surface, xdg_surface, popup))
    }

    /// Show a panel of one color that covers `anchor`'s edges, and reserves `reserved` pixels there.
    fn panel(
        &mut self,
        place: (zwlr_layer_shell_v1::Layer, &str),
        anchor: zwlr_layer_surface_v1::Anchor,
        size: ((i32, i32), i32),
        bgra: [u8; 4],
    ) -> Result<Panel, Box<dyn Error>> {
        self.panel_on(None, place, anchor, size, bgra)
    }

    /// [`Self::panel`] on one of the monitors.
    fn panel_on(
        &mut self,
        monitor: Option<usize>,
        (place, namespace): (zwlr_layer_shell_v1::Layer, &str),
        anchor: zwlr_layer_surface_v1::Anchor,
        (size, reserved): ((i32, i32), i32),
        bgra: [u8; 4],
    ) -> Result<Panel, Box<dyn Error>> {
        let qh = self.queue.handle();
        let surface = self.state.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
        let shell = self.state.layer_shell.as_ref().ok_or("no layer shell")?;
        let output = monitor.map(|number| &self.state.outputs[number]);
        let layer = shell.get_layer_surface(&surface, output, place, namespace.to_owned(), &qh, ());
        layer.set_size(u32::try_from(size.0)?, u32::try_from(size.1)?);
        layer.set_anchor(anchor);
        layer.set_exclusive_zone(reserved);
        surface.commit();
        self.queue.roundtrip(&mut self.state)?;
        self.show(&surface, size, bgra)?;
        Ok((surface, layer))
    }

    /// Move a panel to `layer` and let it ask for the keyboard with `keys`.
    fn ask_for_keys(
        &mut self,
        (surface, panel): &Panel,
        layer: zwlr_layer_shell_v1::Layer,
        keys: zwlr_layer_surface_v1::KeyboardInteractivity,
    ) -> TestResult {
        panel.set_layer(layer);
        panel.set_keyboard_interactivity(keys);
        surface.commit();
        self.queue.roundtrip(&mut self.state)?;
        self.queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    fn click(&mut self, (x, y): (i32, i32)) -> TestResult {
        self.pointer.motion_absolute(10, u32::try_from(x)?, u32::try_from(y)?, 1280, 800);
        self.pointer.frame();
        for state in [wl_pointer::ButtonState::Pressed, wl_pointer::ButtonState::Released] {
            self.pointer.button(10, 0x110, state);
            self.pointer.frame();
        }
        self.queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    /// Follow the power of every screen.
    fn follow_power(&mut self) -> Result<Vec<ZwlrOutputPowerV1>, Box<dyn Error>> {
        let qh = self.queue.handle();
        let manager = self.state.power_mgr.as_ref().ok_or("no output power")?;
        let outputs = self.state.outputs.iter().enumerate();
        let powers = outputs.map(|(which, output)| manager.get_output_power(output, &qh, which)).collect();
        self.state.powered = vec![None; self.state.outputs.len()];
        self.queue.roundtrip(&mut self.state)?;
        Ok(powers)
    }

    /// Press or let go of the left mouse button, and return what the app hears of it.
    fn button(&mut self, pressed: bool) -> Result<Vec<(u32, bool)>, Box<dyn Error>> {
        let step = if pressed { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        self.pointer.button(10, 0x110, step);
        self.pointer.frame();
        self.queue.roundtrip(&mut self.state)?;
        Ok(std::mem::take(&mut self.state.buttons))
    }

    /// Wait for the frame in which the compositor looks what is under the pointer.
    fn pointed_at(&mut self, surface: Option<&wayland_client::backend::ObjectId>) -> TestResult {
        let until = Instant::now() + Duration::from_secs(5);
        while self.state.last_pointer_surface.as_ref() != surface {
            if Instant::now() > until {
                return Err(format!("the pointer is at {:?}", self.state.last_pointer_surface).into());
            }
            thread::sleep(Duration::from_millis(20));
            self.queue.roundtrip(&mut self.state)?;
        }
        Ok(())
    }

    /// The popups that the compositor closed since the last call.
    fn closed(&mut self) -> Result<Vec<wayland_client::backend::ObjectId>, Box<dyn Error>> {
        self.queue.roundtrip(&mut self.state)?;
        Ok(std::mem::take(&mut self.state.popups_done))
    }
}

#[test]
fn menus_are_in_front_of_every_window_and_close_with_a_click_into_another_app() -> TestResult {
    const BLUE: [u8; 4] = [240, 40, 20, 255];
    const RED: [u8; 4] = [30, 40, 240, 255];
    const GREEN: [u8; 4] = [20, 230, 30, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-menus";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--width", "1280", "--height", "800"],
    )?;
    let socket = runtime.join(name);
    let client = NeoDeskComp::new(&control);
    let mut app = MenuApp::open(&socket, "MenuApp", (600, 780), BLUE)?;
    let mut other = MenuApp::open(&socket, "OtherApp", (600, 780), RED)?;
    app.queue.roundtrip(&mut app.state)?;
    let (x, y, width, _) = frame_of(&client, "MenuApp")?;
    let (other_x, ..) = frame_of(&client, "OtherApp")?;
    assert!(other_x >= x + width, "the windows stand side by side, the menu's app on the left");
    let color_at = |(x, y): (i32, i32)| -> Result<[u8; 4], Box<dyn Error>> {
        thread::sleep(Duration::from_millis(60));
        let shot = screencopy_blocking(&socket, "HEADLESS-1", None, false)?;
        let at = usize::try_from((y * i32::try_from(shot.width)? + x) * 4)?;
        Ok([shot.pixels[at], shot.pixels[at + 1], shot.pixels[at + 2], shot.pixels[at + 3]])
    };

    // The menu reaches over the other app's window, which is in front of its own one.
    let menu = app.menu(MenuOf::Window, (width - 40, 80), GREEN, true)?;
    let over_other = (x + width + 60, y + 100);
    assert_eq!(color_at(over_other)?, GREEN, "a menu is in front of every window");
    app.click(over_other)?;
    assert_eq!(app.state.last_pointer_surface, Some(menu.0.id()), "and gets the clicks there");
    app.click((x + 50, y + 300))?;
    assert_eq!(app.closed()?, [], "a click into its own app is the app's to handle");

    // A menu of the menu closes with it, and first.
    let nested = app.menu(MenuOf::Menu(&menu), (100, 60), WHITE, true)?;
    let in_other = (other_x + 400, y + 500);
    other.click(in_other)?;
    assert_eq!(app.closed()?, [nested.2.id(), menu.2.id()]);
    assert_eq!(color_at(over_other)?, RED, "they are gone at once");
    assert!(other.state.last_pointer_surface.is_some(), "and the other app got the click");
    for (surface, xdg_surface, popup) in [nested, menu] {
        popup.destroy();
        xdg_surface.destroy();
        surface.destroy();
    }

    // The keyboard goes to another app, for example with Alt+Tab, or to nothing on an empty workspace.
    for to_empty_workspace in [false, true] {
        app.click((x + 50, y + 300))?;
        let menu = app.menu(MenuOf::Window, (width - 40, 80), GREEN, true)?;
        assert_eq!(app.closed()?, []);
        if to_empty_workspace {
            client.switch_workspace("5")?;
            client.switch_workspace("1")?;
        } else {
            let windows = client.windows()?;
            client.focus_window(windows.iter().find(|window| window.title == "OtherApp").ok_or("no window")?)?;
        }
        assert_eq!(app.closed()?, [menu.2.id()], "to an empty workspace: {to_empty_workspace}");
    }

    // The bar and the desktop close it, though they don't take the keyboard. A panel in front of everything, such as
    // the on-screen keyboard, leaves it open. A tooltip, for which its app asked for nothing, stays in any case.
    for (place, closes) in [(zwlr_layer_shell_v1::Layer::Top, true), (zwlr_layer_shell_v1::Layer::Overlay, false)] {
        app.click((x + 50, y + 300))?;
        let menu = app.menu(MenuOf::Window, (width - 40, 80), GREEN, true)?;
        let tooltip = app.menu(MenuOf::Window, (20, 300), WHITE, false)?;
        let corner = zwlr_layer_surface_v1::Anchor::Bottom | zwlr_layer_surface_v1::Anchor::Right;
        let (panel, layer) = other.panel((place, "panel"), corner, ((200, 100), 0), WHITE)?;
        other.click((1180, 750))?;
        assert_eq!(app.closed()?, if closes { vec![menu.2.id()] } else { vec![] }, "{place:?}");
        assert_eq!(color_at((x + 40, y + 320))?, WHITE, "a tooltip is up to its app");
        for (surface, xdg_surface, popup) in [tooltip, menu] {
            popup.destroy();
            xdg_surface.destroy();
            surface.destroy();
        }
        layer.destroy();
        panel.destroy();
        app.queue.roundtrip(&mut app.state)?;
        other.queue.roundtrip(&mut other.state)?;
    }

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The idle manager could not turn screens off, and nothing but the idle manager turned them on again (#436).
#[test]
fn a_press_lights_the_screens_and_no_app_gets_it() -> TestResult {
    const LEFT: u32 = 0x110;
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-screens-off";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--width", "1280", "--height", "800", "--output", "1920x1080"],
    )?;
    let client = NeoDeskComp::new(&control);
    let mut app = MenuApp::open(&runtime.join(name), "App", (600, 780), [240, 40, 20, 255])?;
    let (x, y, ..) = frame_of(&client, "App")?;
    let powers = app.follow_power()?;
    assert_eq!(app.state.powered, [Some(true), Some(true)]);
    app.click((x + 50, y + 300))?;
    assert_eq!(std::mem::take(&mut app.state.buttons), [(LEFT, true), (LEFT, false)]);

    // One screen is still lit: the PC is used there, and the other one stays off.
    powers[1].set_mode(zwlr_output_power_v1::Mode::Off);
    assert_eq!(app.button(true)?, [(LEFT, true)]);
    assert_eq!(app.button(false)?, [(LEFT, false)]);
    assert_eq!(app.state.powered, [Some(true), Some(false)]);

    // None is lit: the press lights them, and the app hears neither of it nor of its end.
    powers[0].set_mode(zwlr_output_power_v1::Mode::Off);
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.powered, [Some(false), Some(false)]);
    assert_eq!(app.button(true)?, []);
    assert_eq!(app.state.powered, [Some(true), Some(true)]);
    assert_eq!(app.button(false)?, []);
    assert_eq!(app.button(true)?, [(LEFT, true)], "the next press is the app's");
    // Turned off while it is held: its end is the app's too, and lights nothing.
    for power in &powers {
        power.set_mode(zwlr_output_power_v1::Mode::Off);
    }
    assert_eq!(app.button(false)?, [(LEFT, false)]);
    assert_eq!(app.state.powered, [Some(false), Some(false)]);

    // A program that ends is nobody at the PC; the mouse that moves is.
    let other = MenuApp::open(&runtime.join(name), "Other", (600, 780), [30, 40, 240, 255])?;
    other.pointer.destroy();
    drop(other);
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.powered, [Some(false), Some(false)]);
    app.pointer.motion(10, 3.0, 0.0);
    app.pointer.frame();
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.powered, [Some(true), Some(true)]);

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The pointer kept the shape of a window that was gone, and a new window's button under it didn't light up (#440).
#[test]
fn a_window_under_a_still_pointer_is_told_of_it() -> TestResult {
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-hover";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--width", "1280", "--height", "800"],
    )?;
    let client = NeoDeskComp::new(&control);
    let mut app = MenuApp::open(&runtime.join(name), "App", (600, 780), [240, 40, 20, 255])?;
    let mut other = MenuApp::open(&runtime.join(name), "Other", (600, 780), [30, 40, 240, 255])?;
    app.click((300, 700))?;
    app.state.buttons.clear();
    let window = app.state.last_pointer_surface.clone();
    assert!(window.is_some(), "the pointer is on the window");

    // Another workspace is shown, and this one again.
    client.switch_workspace("5")?;
    app.pointed_at(None)?;
    client.switch_workspace("1")?;
    app.pointed_at(window.as_ref())?;

    // A panel of another app opens under the pointer.
    let corner = zwlr_layer_surface_v1::Anchor::Bottom | zwlr_layer_surface_v1::Anchor::Left;
    let open =
        |other: &mut MenuApp| other.panel((zwlr_layer_shell_v1::Layer::Top, "panel"), corner, ((600, 700), 0), WHITE);
    let (panel, layer) = open(&mut other)?;
    other.pointed_at(Some(&panel.id()))?;
    app.pointed_at(None)?;
    assert_eq!(other.state.last_pointer_coords, Some((300.0, 600.0)));

    // It moves: another place of it is under the pointer, which it hears once and not with every frame.
    other.state.motions = 0;
    layer.set_margin(0, 0, 30, 20);
    panel.commit();
    for _ in 0..10 {
        other.show(&panel, (600, 700), WHITE)?;
        thread::sleep(Duration::from_millis(30));
    }
    other.queue.roundtrip(&mut other.state)?;
    assert_eq!(other.state.last_pointer_coords, Some((280.0, 630.0)));
    assert_eq!(other.state.motions, 1);

    // It closes, and what was below it has the pointer again.
    layer.destroy();
    panel.destroy();
    other.queue.roundtrip(&mut other.state)?;
    other.state.last_pointer_surface = None; // a surface that is gone is not left
    app.pointed_at(window.as_ref())?;

    // While a mouse button is held, the app where it went down keeps the pointer.
    assert_eq!(app.button(true)?.len(), 1);
    let (panel, _layer) = open(&mut other)?;
    thread::sleep(Duration::from_millis(200));
    other.queue.roundtrip(&mut other.state)?;
    assert_eq!(other.state.last_pointer_surface, None);
    app.pointed_at(window.as_ref())?;
    assert_eq!(app.button(false)?.len(), 1);
    other.pointed_at(Some(&panel.id()))?;

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The tray's tooltips lay behind the strip below the bar (#370).
#[test]
fn a_tooltip_of_the_bar_is_in_front_of_the_strip_below_it_and_nothing_covers_the_password_prompt() -> TestResult {
    const BAR: [u8; 4] = [240, 40, 20, 255];
    const STRIP: [u8; 4] = [30, 40, 240, 255];
    const TOOLTIP: [u8; 4] = [20, 230, 30, 255];
    const PROMPT: [u8; 4] = [255, 255, 255, 255];
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-bar-popups";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--width", "1280", "--height", "800"],
    )?;
    let socket = runtime.join(name);
    let mut app = MenuApp::open(&socket, "Behind", (600, 700), [90, 90, 90, 255])?;
    let color_at = |(x, y): (i32, i32)| -> Result<[u8; 4], Box<dyn Error>> {
        thread::sleep(Duration::from_millis(60));
        let shot = screencopy_blocking(&socket, "HEADLESS-1", None, false)?;
        let at = usize::try_from((y * i32::try_from(shot.width)? + x) * 4)?;
        Ok([shot.pixels[at], shot.pixels[at + 1], shot.pixels[at + 2], shot.pixels[at + 3]])
    };

    let top = zwlr_layer_surface_v1::Anchor::Top;
    let (bar_surface, bar) = app.panel((zwlr_layer_shell_v1::Layer::Top, "bar"), top, ((1280, 30), 30), BAR)?;
    let (strip_surface, _strip) =
        app.panel((zwlr_layer_shell_v1::Layer::Top, "strip"), top, ((1280, 30), 30), STRIP)?;
    assert_eq!((color_at((600, 15))?, color_at((600, 45))?), (BAR, STRIP), "the strip is below the bar");
    let tooltip = app.menu(MenuOf::Panel(&bar), (560, 25), TOOLTIP, false)?;
    assert_eq!(color_at((600, 45))?, TOOLTIP, "in front of the strip");
    assert_eq!(color_at((600, 100))?, TOOLTIP, "and of the windows");
    app.click((600, 45))?;
    assert_eq!(app.state.last_pointer_surface, Some(tooltip.0.id()), "the pointer finds what is drawn");
    app.click((300, 45))?;
    assert_eq!(app.state.last_pointer_surface, Some(strip_surface.id()));
    app.click((300, 15))?;
    assert_eq!(app.state.last_pointer_surface, Some(bar_surface.id()));

    // Panels in front of everything: a menu of Settings, but the password prompt is in front of that.
    let overlay = zwlr_layer_shell_v1::Layer::Overlay;
    let middle = zwlr_layer_surface_v1::Anchor::empty();
    let (_settings_surface, settings) = app.panel((overlay, "neodesk-settings"), middle, ((800, 600), -1), BAR)?;
    let (prompt_surface, _prompt) = app.panel((overlay, "neodesk-polkit"), middle, ((400, 300), -1), PROMPT)?;
    let _menu = app.menu(MenuOf::Panel(&settings), (120, 200), TOOLTIP, false)?;
    assert_eq!(color_at((380, 400))?, TOOLTIP, "beside the prompt");
    assert_eq!(color_at((500, 400))?, PROMPT, "nothing covers the prompt");
    app.click((500, 400))?;
    assert_eq!(app.state.last_pointer_surface, Some(prompt_surface.id()), "or takes its clicks");

    NeoDeskComp::new(&control).exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The bar and the dock's orb stood in front of every fullscreen video and game, and took its clicks there (#459).
#[test]
fn a_fullscreen_window_covers_the_bar_but_not_what_is_on_the_overlay_layer() -> TestResult {
    const BAR: [u8; 4] = [240, 40, 20, 255];
    const LAUNCHER: [u8; 4] = [255, 255, 255, 255];
    const VIDEO: [u8; 4] = [90, 90, 90, 255];
    const QUESTION: [u8; 4] = [30, 40, 240, 255];
    const OTHER: [u8; 4] = [20, 230, 30, 255];
    const ON_BAR: (i32, i32) = (300, 15);
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-fullscreen";
    let (mut guard, control, events) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--output", "1280x800@1"],
    )?;
    let socket = runtime.join(name);
    let client = NeoDeskComp::new(&control);
    let mut app = MenuApp::open(&socket, "Video", (600, 700), VIDEO)?;
    let color_at = |(x, y): (i32, i32)| -> Result<[u8; 4], Box<dyn Error>> {
        thread::sleep(Duration::from_millis(60));
        let shot = screencopy_blocking(&socket, "HEADLESS-1", None, false)?;
        let at = usize::try_from((y * i32::try_from(shot.width)? + x) * 4)?;
        Ok([shot.pixels[at], shot.pixels[at + 1], shot.pixels[at + 2], shot.pixels[at + 3]])
    };
    let covered = || -> Result<bool, Box<dyn Error>> {
        let Reply::Monitors { monitors } = client.send(&Request::Monitors)? else { return Err("no monitors".into()) };
        let [first, second] = monitors.as_slice() else { return Err("not two monitors".into()) };
        assert!(!second.panels_covered, "the other monitor shows no window");
        Ok(first.panels_covered)
    };
    let (top, overlay) = (zwlr_layer_shell_v1::Layer::Top, zwlr_layer_shell_v1::Layer::Overlay);
    let bar = app.panel((top, "bar"), zwlr_layer_surface_v1::Anchor::Top, ((1280, 30), 30), BAR)?;
    app.click(ON_BAR)?;
    assert_eq!((color_at(ON_BAR)?, covered()?), (BAR, false), "a window leaves the bar free");
    assert_eq!(app.state.last_pointer_surface, Some(bar.0.id()));

    let stream = UnixStream::connect(&events)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut heard = BufReader::new(stream).lines();
    let mut is_told = |wanted: bool| -> TestResult {
        loop {
            let line = heard.next().ok_or("the events ended")??;
            if let Event::WindowFullscreenChanged { fullscreen, .. } = serde_json::from_str(&line)? {
                return if fullscreen == wanted { Ok(()) } else { Err("the wrong way round".into()) };
            }
        }
    };
    app.toplevel.set_fullscreen(None);
    let surface = app.surface.clone();
    app.show(&surface, (1280, 800), VIDEO)?;
    is_told(true)?;
    assert_eq!((color_at(ON_BAR)?, covered()?), (VIDEO, true), "nothing is in front of a fullscreen window");
    app.click(ON_BAR)?;
    assert_eq!(app.state.last_pointer_surface, Some(surface.id()), "and it gets its clicks");

    let middle = zwlr_layer_surface_v1::Anchor::empty();
    let launcher = app.panel((overlay, "launcher"), middle, ((400, 300), -1), LAUNCHER)?;
    assert_eq!((color_at((640, 400))?, color_at(ON_BAR)?), (LAUNCHER, VIDEO), "the launcher opens over it");
    launcher.1.destroy();
    launcher.0.destroy();
    let dialog = app.dialog((300, 200), QUESTION)?;
    assert_eq!((color_at((640, 400))?, color_at(ON_BAR)?), (QUESTION, VIDEO), "and so does its dialog");
    dialog.2.destroy();
    dialog.1.destroy();
    dialog.0.destroy();
    app.queue.roundtrip(&mut app.state)?;

    let other = MenuApp::open(&socket, "Other", (600, 700), OTHER)?;
    assert_eq!((color_at(ON_BAR)?, covered()?), (BAR, false), "the user went to another window: the bar is back");
    drop(other);
    assert_eq!((color_at(ON_BAR)?, covered()?), (VIDEO, true), "and back to the video");

    app.toplevel.unset_fullscreen();
    app.show(&surface, (600, 700), VIDEO)?;
    is_told(false)?;
    assert_eq!((color_at(ON_BAR)?, covered()?), (BAR, false));
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// A game that opens fullscreen covers the bar with its first picture, and nothing told the desktop then: the dock's
/// orb went on drawing behind it.
#[test]
fn the_desktop_hears_when_a_window_that_opens_fullscreen_covers_the_bar() -> TestResult {
    const GAME: [u8; 4] = [90, 90, 90, 255];
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-game";
    let (mut guard, control, events) =
        spawn_headless_with(&runtime, &tmp.path().join("config"), &tmp.path().join("state"), name, "1", &[])?;
    let socket = runtime.join(name);
    let client = NeoDeskComp::new(&control);
    let stream = UnixStream::connect(&events)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut heard = BufReader::new(stream).lines();
    let mut is_told = |wanted: bool| -> TestResult {
        loop {
            let line = heard.next().ok_or("the events ended")??;
            if let Event::PanelsCoveredChanged { monitor, covered } = serde_json::from_str(&line)? {
                assert_eq!((monitor.as_str(), covered), ("HEADLESS-1", wanted));
                break;
            }
        }
        let Reply::Monitors { monitors } = client.send(&Request::Monitors)? else { return Err("no monitors".into()) };
        assert_eq!(monitors[0].panels_covered, wanted, "the answer says the same as the event");
        Ok(())
    };
    let game = MenuApp::open_as(&socket, "Game", (1280, 800), GAME, |window| window.set_fullscreen(None))?;
    is_told(true)?;
    let windows = client.wire_windows()?;
    let [window] = windows.as_slice() else { return Err("not one window".into()) };
    for (workspace, covered) in [("2", false), ("1", true)] {
        let (address, workspace) = (window.address.clone(), workspace.to_owned());
        assert!(matches!(client.send(&Request::MoveWindowToWorkspace { address, workspace })?, Reply::Ok));
        is_told(covered)?;
    }
    drop(game);
    is_told(false)?;
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Start `neodesk-comp --nested` as an app of the desktop at `host`, and wait until it takes commands.
fn spawn_nested_in(runtime: &Path, host: &str, name: &str) -> Result<(CompGuard, PathBuf), Box<dyn Error>> {
    let (control, events) = (runtime.join("nested.sock"), runtime.join("nested-events.sock"));
    let child = Command::new(env!("CARGO_BIN_EXE_neodesk-comp"))
        .args(["--nested", "--socket", name, "--ipc-socket"])
        .arg(&control)
        .arg("--events-socket")
        .arg(&events)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("XDG_CONFIG_HOME", runtime.join("nested-config"))
        .env("XDG_STATE_HOME", runtime.join("nested-state"))
        .env("WAYLAND_DISPLAY", host)
        .env("LIBGL_ALWAYS_SOFTWARE", "1")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let guard = CompGuard { child };
    assert!(wait_for_socket(&control, Duration::from_secs(10)), "the nested desktop takes commands");
    Ok((guard, control))
}

/// The first and the last row of a picture that show a color, if any does.
type Rows = Option<(usize, usize)>;

/// The nested desktop was drawn upside down (#466), and with the bar in front of a fullscreen window.
#[test]
fn a_nested_desktop_is_drawn_upright_and_a_fullscreen_window_covers_its_bar() -> TestResult {
    const BAR: [u8; 4] = [240, 40, 20, 255];
    const VIDEO: [u8; 4] = [90, 200, 90, 255];
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let (host, name) = ("wayland-neodesk-host", "wayland-neodesk-nested");
    let (_host_guard, _, _) =
        spawn_headless(&runtime, &tmp.path().join("config"), &tmp.path().join("state"), host, "1")?;
    let (mut guard, control) = spawn_nested_in(&runtime, host, name)?;
    let (host, nested) = (runtime.join(host), runtime.join(name));
    let mut app = MenuApp::open(&nested, "Video", (600, 400), VIDEO)?;
    let top = zwlr_layer_shell_v1::Layer::Top;
    app.panel((top, "bar"), zwlr_layer_surface_v1::Anchor::Top, ((600, 30), 30), BAR)?;

    let rows_of = |color: [u8; 4]| -> Result<Rows, Box<dyn Error>> {
        let shot = screencopy_blocking(&host, "HEADLESS-1", None, false)?;
        let rows = shot.pixels.chunks_exact(usize::try_from(shot.width)? * 4).enumerate();
        let mut with_it = rows.filter(|(_, row)| row.as_chunks::<4>().0.contains(&color)).map(|(y, _)| y);
        Ok(with_it.next().map(|first| (first, with_it.next_back().unwrap_or(first))))
    };
    // Wait until the bar and the window are where they belong; where they are.
    let look = |wanted: &dyn Fn(Rows, Rows) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (bar, window) = (rows_of(BAR)?, rows_of(VIDEO)?);
            let settled = wanted(bar, window);
            if settled || Instant::now() > deadline {
                return Ok::<_, Box<dyn Error>>((settled, bar, window));
            }
            thread::sleep(Duration::from_millis(50));
        }
    };
    let upright = look(&|bar, window| bar.zip(window).is_some_and(|(bar, window)| bar.1 < window.0))?;
    assert!(upright.0, "the bar is above the window: {upright:?}");
    app.toplevel.set_fullscreen(None);
    let surface = app.surface.clone();
    app.show(&surface, (1280, 800), VIDEO)?;
    let covered = look(&|bar, window| bar.is_none() && window.is_some())?;
    assert!(covered.0, "nothing is in front of a fullscreen window: {covered:?}");
    NeoDeskComp::new(&control).exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The dock is always on the screen. Opened with a key, it got no keys: Esc and the arrows did nothing (#460).
#[test]
fn a_panel_on_the_screen_that_opens_gets_the_keyboard_until_it_closes_or_the_user_goes_on() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-dock-keys";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--width", "1280", "--height", "800"],
    )?;
    let client = NeoDeskComp::new(&control);
    let mut app = MenuApp::open(&runtime.join(name), "App", (1280, 700), [90, 90, 90, 255])?;
    let keyboard = app.state.seat.as_ref().ok_or("no wl_seat")?.get_keyboard(&app.queue.handle(), ());
    app.state.keyboard = Some(keyboard);
    let (top, overlay) = (zwlr_layer_shell_v1::Layer::Top, zwlr_layer_shell_v1::Layer::Overlay);
    let (on_demand, no_keys) =
        (zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand, zwlr_layer_surface_v1::KeyboardInteractivity::None);
    let (surface, dock) =
        app.panel((top, "dock"), zwlr_layer_surface_v1::Anchor::Bottom, ((200, 100), 0), [255, 255, 255, 255])?;
    let (window, panel) = (Some(app.surface.id()), Some(surface.id()));
    let ask = |app: &mut MenuApp, layer, keys| -> TestResult {
        dock.set_layer(layer);
        dock.set_keyboard_interactivity(keys);
        surface.commit();
        app.queue.roundtrip(&mut app.state)?;
        app.queue.roundtrip(&mut app.state)?;
        Ok(())
    };
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.keyboard_focus, window, "at rest it leaves the keyboard to the window");
    ask(&mut app, overlay, on_demand)?;
    assert_eq!(app.state.keyboard_focus, panel, "the open dock has it");
    ask(&mut app, top, no_keys)?;
    assert_eq!(app.state.keyboard_focus, window, "and gives it back");
    ask(&mut app, overlay, on_demand)?;
    app.click((640, 300))?;
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.keyboard_focus, window, "the user goes on in the window");
    ask(&mut app, overlay, on_demand)?;
    assert_eq!(app.state.keyboard_focus, window, "a panel that stays open doesn't take it again with its next picture");
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The dock is there from the start of the session and Settings is not, so the dock opened behind Settings (#471).
#[test]
fn the_panel_that_opens_last_is_in_front_and_has_the_keyboard() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as Keys};

    const DOCK: [u8; 4] = [255, 255, 255, 255];
    const SETTINGS: [u8; 4] = [240, 40, 20, 255];
    const ON_DOCK: (i32, i32) = (640, 750);
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-panel-order";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--output", "1280x800@1"],
    )?;
    let socket = runtime.join(name);
    let mut app = MenuApp::open(&socket, "App", (1280, 700), [90, 90, 90, 255])?;
    let keyboard = app.state.seat.as_ref().ok_or("no wl_seat")?.get_keyboard(&app.queue.handle(), ());
    app.state.keyboard = Some(keyboard);
    let color_of_dock = || -> Result<[u8; 4], Box<dyn Error>> {
        thread::sleep(Duration::from_millis(60));
        let shot = screencopy_blocking(&socket, "HEADLESS-1", None, false)?;
        let at = usize::try_from((ON_DOCK.1 * i32::try_from(shot.width)? + ON_DOCK.0) * 4)?;
        Ok([shot.pixels[at], shot.pixels[at + 1], shot.pixels[at + 2], shot.pixels[at + 3]])
    };
    let (top, overlay) = (zwlr_layer_shell_v1::Layer::Top, zwlr_layer_shell_v1::Layer::Overlay);
    let (small, large) = (((400, 100), 0), ((1280, 800), -1));
    let docks = [0, 1].map(|monitor| app.panel_on(Some(monitor), (top, "dock"), Anchor::Bottom, small, DOCK));
    let [dock, other_dock] = docks;
    let (dock, other_dock) = (dock?, other_dock?);
    let settings = app.panel_on(Some(0), (overlay, "neodesk-settings"), Anchor::empty(), large, SETTINGS)?;
    app.ask_for_keys(&settings, overlay, Keys::Exclusive)?;
    assert_eq!(app.state.keyboard_focus, Some(settings.0.id()));
    assert_eq!(color_of_dock()?, SETTINGS, "Settings covers the resting dock");

    app.ask_for_keys(&dock, overlay, Keys::OnDemand)?;
    assert_eq!(app.state.keyboard_focus, Some(dock.0.id()), "the open dock has the keyboard");
    assert_eq!(color_of_dock()?, DOCK, "and is in front");
    app.click(ON_DOCK)?;
    assert_eq!(app.state.last_pointer_surface, Some(dock.0.id()), "where it gets the clicks");
    app.show(&settings.0, large.0, SETTINGS)?;
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.keyboard_focus, Some(dock.0.id()), "a picture of Settings doesn't take the keyboard back");
    assert_eq!(color_of_dock()?, DOCK, "or bring Settings to the front");

    app.ask_for_keys(&dock, top, Keys::None)?;
    assert_eq!(app.state.keyboard_focus, Some(settings.0.id()), "the dock is closed");
    assert_eq!(color_of_dock()?, SETTINGS);
    app.ask_for_keys(&dock, overlay, Keys::Exclusive)?;
    assert_eq!(app.state.keyboard_focus, Some(dock.0.id()), "all applications, which has the keyboard to itself");
    app.ask_for_keys(&other_dock, overlay, Keys::Exclusive)?;
    assert_eq!(app.state.keyboard_focus, Some(other_dock.0.id()), "the one on the other monitor was opened last");
    app.ask_for_keys(&other_dock, top, Keys::None)?;

    let prompt = app.panel_on(Some(0), (overlay, "neodesk-polkit"), Anchor::Bottom, small, SETTINGS)?;
    app.ask_for_keys(&prompt, overlay, Keys::Exclusive)?;
    assert_eq!(app.state.keyboard_focus, Some(prompt.0.id()));
    app.ask_for_keys(&dock, top, Keys::None)?;
    app.ask_for_keys(&dock, overlay, Keys::OnDemand)?;
    assert_eq!(app.state.keyboard_focus, Some(prompt.0.id()), "nothing takes the keyboard from the password prompt");
    assert_eq!(color_of_dock()?, SETTINGS, "or opens in front of it");
    prompt.1.destroy();
    prompt.0.destroy();
    app.queue.roundtrip(&mut app.state)?;
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.keyboard_focus, Some(dock.0.id()), "the dock waited for it behind the prompt");

    NeoDeskComp::new(&control).exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn a_panel_under_a_fullscreen_window_does_not_take_its_keyboard() -> TestResult {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as Keys};

    const VIDEO: [u8; 4] = [90, 90, 90, 255];
    const PANEL: [u8; 4] = [255, 255, 255, 255];
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let name = "wayland-neodesk-covered-panel";
    let (mut guard, control, _) = spawn_headless_with(
        &runtime,
        &tmp.path().join("config"),
        &tmp.path().join("state"),
        name,
        "1",
        &["--output", "1280x800@1"],
    )?;
    let mut app = MenuApp::open(&runtime.join(name), "Video", (600, 700), VIDEO)?;
    let keyboard = app.state.seat.as_ref().ok_or("no wl_seat")?.get_keyboard(&app.queue.handle(), ());
    app.state.keyboard = Some(keyboard);
    let (top, overlay) = (zwlr_layer_shell_v1::Layer::Top, zwlr_layer_shell_v1::Layer::Overlay);
    let small = ((400, 100), 0);
    let dock = app.panel_on(Some(0), (top, "dock"), Anchor::Bottom, small, PANEL)?;
    let surface = app.surface.clone();
    app.toplevel.set_fullscreen(None);
    app.show(&surface, (1280, 800), VIDEO)?;
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.keyboard_focus, Some(surface.id()));

    for keys in [Keys::OnDemand, Keys::None, Keys::Exclusive, Keys::None, Keys::OnDemand] {
        app.ask_for_keys(&dock, top, keys)?;
        assert_eq!(app.state.keyboard_focus, Some(surface.id()), "nobody sees the dock that asks with {keys:?}");
    }
    app.toplevel.unset_fullscreen();
    app.show(&surface, (600, 700), VIDEO)?;
    let launcher = app.panel_on(Some(0), (overlay, "launcher"), Anchor::empty(), small, PANEL)?;
    app.ask_for_keys(&launcher, overlay, Keys::Exclusive)?;
    assert_eq!(app.state.keyboard_focus, Some(launcher.0.id()));
    launcher.1.destroy();
    launcher.0.destroy();
    app.queue.roundtrip(&mut app.state)?;
    app.queue.roundtrip(&mut app.state)?;
    assert_eq!(app.state.keyboard_focus, Some(surface.id()), "the dock has not waited for the keyboard since then");

    app.ask_for_keys(&dock, top, Keys::None)?;
    app.ask_for_keys(&dock, top, Keys::OnDemand)?;
    assert_eq!(app.state.keyboard_focus, Some(dock.0.id()), "the dock is seen again");

    NeoDeskComp::new(&control).exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
#[allow(clippy::too_many_lines)]
fn csd_pointer_and_popup_coordinates_are_pixel_exact_at_hidpi() -> TestResult {
    use std::os::unix::fs::FileExt as _;

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-csd-coords";

    // Match the 2560x1600@2 Retina primary panel (1280x800 logical space).
    let (mut guard, control_sock, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        wayland_name,
        "2",
        &["--width", "2560", "--height", "1600"],
    )?;
    let socket_path = runtime.join(wayland_name);
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(&socket_path)?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<PointerCoordClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut app = PointerCoordClient::default();
    queue.roundtrip(&mut app)?;

    let compositor = app.compositor.clone().ok_or("missing wl_compositor")?;
    let shm = app.shm.clone().ok_or("missing wl_shm")?;
    let xdg_wm = app.xdg_wm_base.clone().ok_or("missing xdg_wm_base")?;
    let vptr =
        app.vptr_mgr.as_ref().ok_or("missing zwlr_virtual_pointer_manager_v1")?.create_virtual_pointer(None, &qh, ());

    let make_solid_buf =
        |w: i32,
         h: i32,
         bgra: [u8; 4]|
         -> Result<(tempfile::NamedTempFile, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer), Box<dyn Error>> {
            let mut bytes = Vec::with_capacity(usize::try_from(w * h * 4)?);
            for _ in 0..(w * h) {
                bytes.extend_from_slice(&bgra);
            }
            let file = tempfile::NamedTempFile::new()?;
            file.as_file().set_len(u64::try_from(bytes.len())?)?;
            file.as_file().write_all_at(&bytes, 0)?;
            let pool = shm.create_pool(std::os::fd::AsFd::as_fd(file.as_file()), i32::try_from(bytes.len())?, &qh, ());
            let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
            Ok((file, pool, buf))
        };

    // 1. Main CSD window matching GTK 4's neodesk-explorer: 20px CSD shadow margin on all sides +
    //    wider 12px invisible resize-handle input region (8..W-8).
    let (win_w, win_h, csd) = (1268_i32, 788_i32, 20_i32);
    let main_surf = compositor.create_surface(&qh, ());
    let main_xdg = xdg_wm.get_xdg_surface(&main_surf, &qh, ());
    let main_top = main_xdg.get_toplevel(&qh, ());
    main_top.set_app_id("org.neodesk.CsdPointerTest".to_owned());
    main_top.set_title("CSD Pointer Test".to_owned());
    main_surf.commit();
    queue.roundtrip(&mut app)?;

    let (_f_main, _p_main, b_main) = make_solid_buf(win_w + 2 * csd, win_h + 2 * csd, [240, 40, 20, 255])?;
    main_xdg.set_window_geometry(csd, csd, win_w, win_h);
    let input_region = compositor.create_region(&qh, ());
    input_region.add(8, 8, win_w + 24, win_h + 24);
    main_surf.set_input_region(Some(&input_region));
    input_region.destroy();
    main_surf.attach(Some(&b_main), 0, 0);
    main_surf.commit();
    queue.roundtrip(&mut app)?;

    let (wx, wy, _, _) = frame_of(&client, "CSD Pointer Test")?;
    assert!(wx > 0 && wy > 0, "expected tiled gap margin, got ({wx}, {wy})");

    let move_abs =
        |x: i32, y: i32, queue: &mut EventQueue<PointerCoordClient>, app: &mut PointerCoordClient| -> TestResult {
            vptr.motion_absolute(10, u32::try_from(x)?, u32::try_from(y)?, 1280, 800);
            vptr.frame();
            queue.roundtrip(app)?;
            Ok(())
        };

    // Main window hit-test: logical (wx + 50, wy + 70) MUST reach surface-local (50 + 20, 70 + 20) = (70, 90).
    move_abs(wx + 50, wy + 70, &mut queue, &mut app)?;
    assert_eq!(app.last_pointer_surface.as_ref(), Some(&main_surf.id()), "pointer must hit main CSD surface");
    let (sx, sy) = app.last_pointer_coords.ok_or("missing main pointer coords")?;
    assert!((sx - 70.0).abs() < 0.01 && (sy - 90.0).abs() < 0.01, "expected (70, 90), got ({sx}, {sy})");

    // Tiled CSD shadow isolation: logical (wx - 3, wy + 70) sits inside GTK's invisible resize-handle
    // margin outside the clipped tile rectangle and MUST NOT steal pointer focus.
    move_abs(wx - 3, wy + 70, &mut queue, &mut app)?;
    assert_ne!(
        app.last_pointer_surface.as_ref(),
        Some(&main_surf.id()),
        "tiled window's clipped CSD shadow margin must not capture pointer outside its tile"
    );

    // 2. Context-menu xdg_popup anchored at (100, 80) relative to window geometry (win_loc),
    //    with its own (8, 6) CSD shadow offset and solid green pixels.
    let (anchor_x, anchor_y) = (100_i32, 80_i32);
    let (pop_w, pop_h) = (160_i32, 120_i32);
    let (inset_x, inset_y) = (8_i32, 6_i32);
    let pos = xdg_wm.create_positioner(&qh, ());
    pos.set_size(pop_w, pop_h);
    pos.set_anchor_rect(anchor_x, anchor_y, 1, 1);
    pos.set_anchor(xdg_positioner::Anchor::TopLeft);
    pos.set_gravity(xdg_positioner::Gravity::BottomRight);
    let pop_surf = compositor.create_surface(&qh, ());
    let pop_xdg = xdg_wm.get_xdg_surface(&pop_surf, &qh, ());
    let pop = pop_xdg.get_popup(Some(&main_xdg), &pos, &qh, ());
    pop_surf.commit();
    queue.roundtrip(&mut app)?;

    let (_f_pop, _p_pop, b_pop) = make_solid_buf(pop_w + 2 * inset_x, pop_h + 2 * inset_y, [20, 230, 30, 255])?;
    pop_xdg.set_window_geometry(inset_x, inset_y, pop_w, pop_h);
    pop_surf.attach(Some(&b_pop), 0, 0);
    pop_surf.commit();
    queue.roundtrip(&mut app)?;

    // Move pointer into popup at logical (wx + 100 + 30, wy + 80 + 25).
    // Must hit pop_surf at popup-surface-local (30 + 8, 25 + 6) = (38, 31) with 0 px error!
    move_abs(wx + anchor_x + 30, wy + anchor_y + 25, &mut queue, &mut app)?;
    assert_eq!(app.last_pointer_surface.as_ref(), Some(&pop_surf.id()), "pointer must hit xdg_popup");
    let (px, py) = app.last_pointer_coords.ok_or("missing popup pointer coords")?;
    assert!((px - 38.0).abs() < 0.01 && (py - 31.0).abs() < 0.01, "expected popup (38, 31), got ({px}, {py})");

    // Verify rendered pixels via 2x HiDPI screencopy match the exact same logical coordinates!
    thread::sleep(Duration::from_millis(60));
    let shot = screencopy_blocking(&socket_path, "HEADLESS-1", None, false)?;
    assert_eq!((shot.width, shot.height), (2560, 1600));
    let px_at = |lx: i32, ly: i32| -> [u8; 4] {
        let x = usize::try_from(lx * 2).expect("x");
        let y = usize::try_from(ly * 2).expect("y");
        let idx = (y * usize::try_from(shot.width).expect("w") + x) * 4;
        [shot.pixels[idx], shot.pixels[idx + 1], shot.pixels[idx + 2], shot.pixels[idx + 3]]
    };
    let inside_popup = px_at(wx + anchor_x + 30, wy + anchor_y + 25);
    assert!(
        inside_popup[1] > 200 && inside_popup[0] < 60,
        "rendered popup pixel at exact hitbox coord must be green, got {inside_popup:?}"
    );
    let left_of_popup = px_at(wx + anchor_x - 10, wy + anchor_y + 25);
    assert!(
        left_of_popup[0] > 200 && left_of_popup[1] < 80,
        "10px left of popup anchor must still show blue main window (popup not shifted by -20px CSD offset), got {left_of_popup:?}"
    );

    // 3. Nested submenu overlapping parent popup by 4px (like neodesk-explorer's `Compress >` submenu).
    let sub_positioner = xdg_wm.create_positioner(&qh, ());
    sub_positioner.set_size(100, 80);
    sub_positioner.set_anchor_rect(pop_w - 4, 20, 1, 1);
    sub_positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    sub_positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    let sub_surf = compositor.create_surface(&qh, ());
    let sub_xdg = xdg_wm.get_xdg_surface(&sub_surf, &qh, ());
    let sub_menu = sub_xdg.get_popup(Some(&pop_xdg), &sub_positioner, &qh, ());
    sub_surf.commit();
    queue.roundtrip(&mut app)?;

    let (_f_sub, _p_sub, b_sub) = make_solid_buf(100, 80, [30, 40, 240, 255])?;
    sub_xdg.set_window_geometry(0, 0, 100, 80);
    sub_surf.attach(Some(&b_sub), 0, 0);
    sub_surf.commit();
    queue.roundtrip(&mut app)?;

    // Pointer inside the 4px overlap zone MUST hit child submenu, NOT parent popup!
    move_abs(wx + anchor_x + pop_w - 2, wy + anchor_y + 35, &mut queue, &mut app)?;
    assert_eq!(
        app.last_pointer_surface.as_ref(),
        Some(&sub_surf.id()),
        "nested submenu must win hit-test over overlapping parent popup"
    );
    let (mx, my) = app.last_pointer_coords.ok_or("missing submenu coords")?;
    assert!((mx - 2.0).abs() < 0.01 && (my - 15.0).abs() < 0.01, "expected submenu (2, 15), got ({mx}, {my})");

    sub_menu.destroy();
    sub_xdg.destroy();
    sub_surf.destroy();
    pop.destroy();
    pop_xdg.destroy();
    pop_surf.destroy();
    queue.roundtrip(&mut app)?;

    // 4. Popup anchored near bottom-right corner must be constrained inside output bounds.
    let edge_positioner = xdg_wm.create_positioner(&qh, ());
    edge_positioner.set_size(200, 200);
    edge_positioner.set_anchor_rect(1220, 740, 1, 1);
    edge_positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    edge_positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    edge_positioner.set_constraint_adjustment(
        xdg_positioner::ConstraintAdjustment::FlipX
            | xdg_positioner::ConstraintAdjustment::FlipY
            | xdg_positioner::ConstraintAdjustment::SlideX
            | xdg_positioner::ConstraintAdjustment::SlideY,
    );
    let edge_surf = compositor.create_surface(&qh, ());
    let edge_xdg = xdg_wm.get_xdg_surface(&edge_surf, &qh, ());
    let edge_menu = edge_xdg.get_popup(Some(&main_xdg), &edge_positioner, &qh, ());
    edge_surf.commit();
    queue.roundtrip(&mut app)?;

    let (ex, ey, ew, eh) = app
        .popup_configures
        .iter()
        .rev()
        .find(|(id, ..)| *id == edge_menu.id())
        .map(|(_, x, y, w, h)| (*x, *y, *w, *h))
        .ok_or("missing constrained edge popup configure")?;
    assert!(wx + ex >= 0 && wx + ex + ew <= 1280, "edge popup X ({wx}+{ex}, w={ew}) must stay inside 0..1280");
    assert!(wy + ey >= 0 && wy + ey + eh <= 800, "edge popup Y ({wy}+{ey}, h={eh}) must stay inside 0..800");

    edge_menu.destroy();
    edge_xdg.destroy();
    edge_surf.destroy();
    pos.destroy();
    sub_positioner.destroy();
    edge_positioner.destroy();
    vptr.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn moving_window_to_new_workspace_emits_workspace_changed_and_lists_new_workspace() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = dir.path().join("run");
    let config_home = dir.path().join("config");
    let state_home = dir.path().join("state");
    let wayland_name = "wayland-neodesk-move-ws-test";
    let (mut guard, control_sock, events_sock) =
        spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;

    let client = NeoDeskComp::new(control_sock);
    let stream = UnixStream::connect(&events_sock)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut events = BufReader::new(stream);

    let wayland_stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(wayland_stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;
    queue.roundtrip(&mut proto)?;

    let _win = map_test_window(&mut proto, &mut queue, &qh, "SendAway")?;
    let wins = client.windows()?;
    assert_eq!(wins.len(), 1);
    assert_eq!(wins[0].workspace, "1");

    // Drain any initial WindowOpened/ActiveWindowChanged events before sending the window away.
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut buf = String::new();
    while Instant::now() < deadline {
        buf.clear();
        if events.get_ref().set_nonblocking(true).is_ok() {
            match events.read_line(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
    events.get_ref().set_nonblocking(false)?;

    // Silently move window to a brand-new workspace "4" without switching active workspace.
    client.move_window_to_workspace(&wins[0], "4")?;

    // Must immediately broadcast WorkspaceChanged so neodesk-bar populates workspace "4" right away.
    let mut saw_ws_changed = false;
    for _ in 0..8 {
        buf.clear();
        let n = events.read_line(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Ok(Event::WorkspaceChanged { workspace }) = serde_json::from_str::<Event>(buf.trim()) {
            assert_eq!(workspace, "1", "active workspace stays 1 when moving silently");
            saw_ws_changed = true;
            break;
        }
    }
    assert!(saw_ws_changed, "move_window_to_workspace must broadcast Event::WorkspaceChanged");

    // Workspaces query must now list both active "1" and newly occupied "4".
    let (workspaces, active) = client.workspaces()?;
    assert_eq!(active, "1");
    let names: Vec<&str> = workspaces.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, vec!["1", "4"], "bar workspace query must include newly populated workspace 4");
    assert_eq!(workspaces.iter().find(|w| w.name == "4").map(|w| w.windows), Some(1));

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn null_buffer_unmap_removes_window_immediately_and_remaps_cleanly() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let wayland_name = "wayland-neodesk-null-unmap";
    let (mut guard, control_sock, event_sock) =
        spawn_headless(&runtime, &tmp.path().join("config"), &tmp.path().join("state"), wayland_name, "1")?;

    let client = NeoDeskComp::new(control_sock);
    let event_stream = UnixStream::connect(&event_sock)?;
    event_stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut events = BufReader::new(event_stream);

    let wayland_stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(wayland_stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;
    queue.roundtrip(&mut proto)?;

    let win = map_test_window(&mut proto, &mut queue, &qh, "HideOnClose")?;
    let wins = client.windows()?;
    assert_eq!(wins.len(), 1);
    let addr = wins[0].address.clone();

    // Drain initial WindowOpened / ActiveWindowChanged events.
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut buf = String::new();
    while Instant::now() < deadline {
        buf.clear();
        if events.get_ref().set_nonblocking(true).is_ok() {
            match events.read_line(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
    events.get_ref().set_nonblocking(false)?;

    // Commit a NULL buffer (standard xdg-shell unmap used by GTK/Qt/Electron apps when hiding/closing).
    win.surface.attach(None, 0, 0);
    win.surface.commit();
    queue.roundtrip(&mut proto)?;

    let mut saw_closed = false;
    let mut saw_ws_changed = false;
    for _ in 0..8 {
        buf.clear();
        let n = events.read_line(&mut buf)?;
        if n == 0 {
            break;
        }
        match serde_json::from_str::<Event>(buf.trim()) {
            Ok(Event::WindowClosed { address }) if address == addr => saw_closed = true,
            Ok(Event::WorkspaceChanged { .. }) => saw_ws_changed = true,
            _ => {}
        }
        if saw_closed && saw_ws_changed {
            break;
        }
    }
    assert!(saw_closed, "null-buffer unmap must emit Event::WindowClosed");
    assert!(saw_ws_changed, "null-buffer unmap must emit Event::WorkspaceChanged");
    assert!(client.windows()?.is_empty(), "unmapped window must disappear immediately from window list");
    let (workspaces, _) = client.workspaces()?;
    assert_eq!(workspaces.iter().find(|w| w.name == "1").map(|w| w.windows), Some(0));

    // Re-attaching a valid buffer must remap the window cleanly.
    win.surface.attach(Some(&win.buffer), 0, 0);
    win.surface.commit();
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.windows()?.len(), 1, "re-attaching a buffer must remap the window");

    // Destroying the xdg_toplevel must immediately remove the window.
    win.toplevel.destroy();
    queue.roundtrip(&mut proto)?;
    assert!(client.windows()?.is_empty(), "destroyed toplevel must be removed immediately");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn exclusive_zone_relocate_syncs_atomically_on_resized_commit_and_layer_redraw_skips_relayout() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-excl-sync";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    // 1. Map a top layer surface reserving 30 px (like neodesk-bar).
    let lstream = UnixStream::connect(runtime.join(wayland_name))?;
    let lconn = Connection::from_socket(lstream)?;
    let mut lqueue = lconn.new_event_queue::<LayerClient>();
    let lqh = lqueue.handle();
    let _lreg = lconn.display().get_registry(&lqh, ());
    let mut lc = LayerClient::default();
    lqueue.roundtrip(&mut lc)?;
    let lcomp = lc.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let lshell = lc.layer_shell.as_ref().ok_or("missing zwlr_layer_shell_v1")?.clone();
    let bar_surf = lcomp.create_surface(&lqh, ());
    let bar_layer =
        lshell.get_layer_surface(&bar_surf, None, zwlr_layer_shell_v1::Layer::Top, "neodesk-bar".to_owned(), &lqh, ());
    bar_layer.set_anchor(
        zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left | zwlr_layer_surface_v1::Anchor::Right,
    );
    bar_layer.set_size(0, 30);
    bar_layer.set_exclusive_zone(30);
    bar_surf.commit();
    lqueue.roundtrip(&mut lc)?;

    // 2. Map a tiled toplevel matching the compositor's exact configured size.
    let wstream = UnixStream::connect(runtime.join(wayland_name))?;
    let wconn = Connection::from_socket(wstream)?;
    let mut wqueue = wconn.new_event_queue::<ProtoClient>();
    let wqh = wqueue.handle();
    let _wreg = wconn.display().get_registry(&wqh, ());
    let mut proto = ProtoClient::default();
    wqueue.roundtrip(&mut proto)?;
    let wcomp = proto.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let wm_base = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let shm = proto.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let win_surf = wcomp.create_surface(&wqh, ());
    let xdg_surf = wm_base.get_xdg_surface(&win_surf, &wqh, ());
    let toplevel = xdg_surf.get_toplevel(&wqh, ());
    toplevel.set_title("SyncResize".to_owned());
    win_surf.commit();
    wqueue.roundtrip(&mut proto)?;
    let (w0, h0) = proto.last_configure_size;
    assert!(w0 > 0 && h0 > 0, "compositor sent initial tiled size");

    let make_buf =
        |w: i32,
         h: i32|
         -> Result<(tempfile::NamedTempFile, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer), Box<dyn Error>> {
            let f = tempfile::NamedTempFile::new()?;
            let len = i32::try_from(usize::try_from(w)? * usize::try_from(h)? * 4)?;
            f.as_file().set_len(u64::try_from(len)?)?;
            let pool = shm.create_pool(std::os::fd::AsFd::as_fd(f.as_file()), len, &wqh, ());
            let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &wqh, ());
            Ok((f, pool, buf))
        };
    let (_f0, _p0, buf0) = make_buf(w0, h0)?;
    xdg_surf.set_window_geometry(0, 0, w0, h0);
    win_surf.attach(Some(&buf0), 0, 0);
    win_surf.commit();
    wqueue.roundtrip(&mut proto)?;

    let before = client.wire_windows()?;
    assert_eq!(before.len(), 1);
    let y0 = before[0].y;
    assert!(y0 >= 30, "window starts below 30px bar, got y={y0}");

    // 3. A layer redraw that does NOT change exclusive_zone must NOT spam redundant configures.
    let cfg_count_before = proto.configure_count;
    bar_surf.commit();
    lqueue.roundtrip(&mut lc)?;
    wqueue.roundtrip(&mut proto)?;
    assert_eq!(
        proto.configure_count, cfg_count_before,
        "layer commit without exclusive-zone change must not spam xdg_toplevel configures"
    );

    // 4. Increase exclusive_zone 30 -> 60 (slide-down menu opens): compositor configures smaller height
    //    and holds the window at y0 until the client commits the matching resized buffer.
    bar_layer.set_size(0, 60);
    bar_layer.set_exclusive_zone(60);
    bar_surf.commit();
    lqueue.roundtrip(&mut lc)?;

    let mid = client.wire_windows()?;
    assert_eq!(mid[0].y, y0, "window must not jump down before committing its resized buffer");

    // A follow-up relayout targeting the exact same size before the resized buffer arrives
    // (e.g. a slide-out tray unmapping right after releasing exclusive_zone) must keep holding
    // `PendingTileLocation` instead of teleporting the old buffer early (`H254`).
    bar_layer.set_size(0, 60);
    bar_surf.commit();
    lqueue.roundtrip(&mut lc)?;
    let mid2 = client.wire_windows()?;
    assert_eq!(mid2[0].y, y0, "follow-up relayout with unchanged target_size must preserve PendingTileLocation");

    // Client receives the new configure, acks it, and commits the matching resized buffer.
    wqueue.roundtrip(&mut proto)?;
    let (w1, h1) = proto.last_configure_size;
    assert_eq!(h1, h0 - 30, "compositor configured 30px shorter height");
    let (_f1, _p1, buf1) = make_buf(w1, h1)?;
    xdg_surf.set_window_geometry(0, 0, w1, h1);
    win_surf.attach(Some(&buf1), 0, 0);
    win_surf.commit();
    wqueue.roundtrip(&mut proto)?;

    let after = client.wire_windows()?;
    assert_eq!(after[0].y, y0 + 30, "window relocates atomically on the exact resized commit");
    assert_eq!(after[0].height, h1);

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn child_dialogs_float_centered_above_parent_without_splitting_tiles() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-child-float";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;
    let comp = proto.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let wm_base = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let shm = proto.shm.as_ref().ok_or("missing wl_shm")?.clone();

    let make_buf =
        |w: i32,
         h: i32|
         -> Result<(tempfile::NamedTempFile, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer), Box<dyn Error>> {
            let f = tempfile::NamedTempFile::new()?;
            let len = i32::try_from(usize::try_from(w)? * usize::try_from(h)? * 4)?;
            f.as_file().set_len(u64::try_from(len)?)?;
            let pool = shm.create_pool(std::os::fd::AsFd::as_fd(f.as_file()), len, &qh, ());
            let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
            Ok((f, pool, buf))
        };

    // 1. Map parent top-level window -> fills entire tiled workspace, floating == false.
    let p_surf = comp.create_surface(&qh, ());
    let p_xdg = wm_base.get_xdg_surface(&p_surf, &qh, ());
    let p_top = p_xdg.get_toplevel(&qh, ());
    p_top.set_title("ParentApp".to_owned());
    p_surf.commit();
    queue.roundtrip(&mut proto)?;
    let (pw, ph) = proto.last_configure_size;
    let (_pf, _pp, p_buf) = make_buf(pw, ph)?;
    p_xdg.set_window_geometry(0, 0, pw, ph);
    p_surf.attach(Some(&p_buf), 0, 0);
    p_surf.commit();
    queue.roundtrip(&mut proto)?;

    let before = client.wire_windows()?;
    assert_eq!(before.len(), 1);
    assert!(!before[0].floating, "top-level parent must remain tiled");
    let parent_rect = (before[0].x, before[0].y, before[0].width, before[0].height);
    let parent_addr = before[0].address.clone();

    // 2. Map child dialog with xdg_toplevel::set_parent(Some(&p_top)) at natural size 480x300.
    let c_surf = comp.create_surface(&qh, ());
    let c_xdg = wm_base.get_xdg_surface(&c_surf, &qh, ());
    let c_top = c_xdg.get_toplevel(&qh, ());
    c_top.set_title("ChildDialog".to_owned());
    c_top.set_parent(Some(&p_top));
    c_surf.commit();
    queue.roundtrip(&mut proto)?;
    let (_cf, _cp, c_buf) = make_buf(480, 300)?;
    c_xdg.set_window_geometry(0, 0, 480, 300);
    c_surf.attach(Some(&c_buf), 0, 0);
    c_surf.commit();
    queue.roundtrip(&mut proto)?;

    let after = client.wire_windows()?;
    assert_eq!(after.len(), 2);
    let parent_now = after.iter().find(|w| w.title == "ParentApp").ok_or("missing parent")?;
    let child_now = after.iter().find(|w| w.title == "ChildDialog").ok_or("missing child")?;

    assert!(!parent_now.floating, "parent remains tiled");
    assert_eq!(
        (parent_now.x, parent_now.y, parent_now.width, parent_now.height),
        parent_rect,
        "floating child dialog must NEVER split or shrink its tiled parent"
    );
    assert!(child_now.floating, "child dialog must report floating=true");
    assert_eq!((child_now.width, child_now.height), (480, 300), "child dialog keeps its natural size");
    let expected_left = parent_rect.0 + (parent_rect.2 - 480) / 2;
    let expected_top = parent_rect.1 + (parent_rect.3 - 300) / 2;
    assert_eq!((child_now.x, child_now.y), (expected_left, expected_top), "child dialog centers over its parent");

    // 3. Moving parent to workspace 2 automatically carries its floating child dialog to workspace 2.
    let parent_win =
        client.windows()?.into_iter().find(|w| w.address == parent_addr).ok_or("missing parent core Window")?;
    client.move_window_to_workspace(&parent_win, "2")?;
    queue.roundtrip(&mut proto)?;
    let moved = client.wire_windows()?;
    let p_moved = moved.iter().find(|w| w.title == "ParentApp").ok_or("missing moved parent")?;
    let c_moved = moved.iter().find(|w| w.title == "ChildDialog").ok_or("missing moved child")?;
    assert_eq!(p_moved.workspace, "2");
    assert_eq!(c_moved.workspace, "2", "floating child must follow its parent across workspaces");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct OverlayFocusClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    vptr_mgr: Option<ZwlrVirtualPointerManagerV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard_focus: Option<wayland_client::backend::ObjectId>,
    /// How often one of the surfaces lost the keyboard.
    keyboard_losses: u32,
    pointer_focus: Option<wayland_client::backend::ObjectId>,
    configured: Vec<(wayland_client::backend::ObjectId, u32)>,
    keys: Vec<(u32, u32)>,
    /// The compositor closed an overlay.
    closed: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for OverlayFocusClient {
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
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, version.min(7), qh, ());
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                    state.pointer = Some(seat.get_pointer(qh, ()));
                    state.seat = Some(seat);
                }
                "zwlr_layer_shell_v1" => state.layer_shell = Some(registry.bind(name, version.min(4), qh, ())),
                "zwlr_virtual_pointer_manager_v1" => state.vptr_mgr = Some(registry.bind(name, version.min(2), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for OverlayFocusClient {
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
impl Dispatch<wl_shm::WlShm, ()> for OverlayFocusClient {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for OverlayFocusClient {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for OverlayFocusClient {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for OverlayFocusClient {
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
impl Dispatch<wl_seat::WlSeat, ()> for OverlayFocusClient {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for OverlayFocusClient {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for OverlayFocusClient {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrVirtualPointerV1, ()> for OverlayFocusClient {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: <ZwlrVirtualPointerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for OverlayFocusClient {
    fn event(
        state: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
            state.configured.push((layer.id(), serial));
        } else if matches!(event, zwlr_layer_surface_v1::Event::Closed) {
            state.closed = true;
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for OverlayFocusClient {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => state.keyboard_focus = Some(surface.id()),
            wl_keyboard::Event::Leave { surface, .. } if state.keyboard_focus.as_ref() == Some(&surface.id()) => {
                state.keyboard_focus = None;
                state.keyboard_losses += 1;
            }
            wl_keyboard::Event::Key { key, state: wayland_client::WEnum::Value(pressed), .. } => {
                state.keys.push((key, u32::from(pressed)));
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for OverlayFocusClient {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter { surface, .. } = event {
            state.pointer_focus = Some(surface.id());
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn polkit_overlay_keeps_keyboard_and_pointer_focus_over_settings_overlay() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = dir.path().join("run");
    let config_home = dir.path().join("config");
    let state_home = dir.path().join("state");
    let wayland_name = "wayland-neodesk-polkit-focus";
    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue: EventQueue<OverlayFocusClient> = conn.new_event_queue();
    let qh = queue.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut st = OverlayFocusClient::default();
    queue.roundtrip(&mut st)?;
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let ls = st.layer_shell.as_ref().ok_or("missing layer_shell")?.clone();
    let vptr = st.vptr_mgr.as_ref().ok_or("missing vptr_mgr")?.create_virtual_pointer(None, &qh, ());

    let make_buf =
        |w: i32,
         h: i32|
         -> Result<(tempfile::NamedTempFile, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer), Box<dyn Error>> {
            let f = tempfile::NamedTempFile::new()?;
            let len = i32::try_from(usize::try_from(w)? * usize::try_from(h)? * 4)?;
            f.as_file().set_len(u64::try_from(len)?)?;
            let pool = shm.create_pool(std::os::fd::AsFd::as_fd(f.as_file()), len, &qh, ());
            let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
            Ok((f, pool, buf))
        };

    // 1. Open Settings full-screen Layer::Overlay with Exclusive keyboard interactivity.
    let s_surf = comp.create_surface(&qh, ());
    let s_layer =
        ls.get_layer_surface(&s_surf, None, zwlr_layer_shell_v1::Layer::Overlay, "neodesk-settings".into(), &qh, ());
    s_layer.set_anchor(zwlr_layer_surface_v1::Anchor::all());
    s_layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    s_surf.commit();
    queue.roundtrip(&mut st)?;
    let (_sf, _sp, s_buf) = make_buf(1280, 800)?;
    s_surf.attach(Some(&s_buf), 0, 0);
    s_surf.commit();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.keyboard_focus, Some(s_surf.id()), "Settings overlay takes initial focus");

    // The on-screen keyboard, opened over Settings: it is in front, and Settings keeps the keyboard focus.
    let k_surf = comp.create_surface(&qh, ());
    let k_layer =
        ls.get_layer_surface(&k_surf, None, zwlr_layer_shell_v1::Layer::Overlay, "neodesk-osk".into(), &qh, ());
    k_layer.set_anchor(zwlr_layer_surface_v1::Anchor::Bottom);
    k_layer.set_size(1280, 300);
    k_layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
    k_surf.commit();
    queue.roundtrip(&mut st)?;
    let (_kf, _kp, k_buf) = make_buf(1280, 300)?;
    k_surf.attach(Some(&k_buf), 0, 0);
    k_surf.commit();
    queue.roundtrip(&mut st)?;
    s_surf.damage_buffer(0, 0, 1280, 800);
    s_surf.commit();
    vptr.motion_absolute(1, 640, 700, 1280, 800);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.pointer_focus, Some(k_surf.id()), "the on-screen keyboard is in front of Settings");
    assert_eq!(st.keyboard_focus, Some(s_surf.id()), "what it types goes to Settings");

    // 2. Open Polkit auth modal Layer::Overlay with Exclusive keyboard interactivity on top of Settings.
    let p_surf = comp.create_surface(&qh, ());
    let p_layer =
        ls.get_layer_surface(&p_surf, None, zwlr_layer_shell_v1::Layer::Overlay, "neodesk-polkit".into(), &qh, ());
    p_layer.set_anchor(zwlr_layer_surface_v1::Anchor::all());
    p_layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    p_surf.commit();
    queue.roundtrip(&mut st)?;
    let (_pf, _pp, p_buf) = make_buf(1280, 800)?;
    p_surf.attach(Some(&p_buf), 0, 0);
    p_surf.commit();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.keyboard_focus, Some(p_surf.id()), "Polkit modal must immediately take keyboard focus");

    // 3. Settings repaints underneath (e.g. theme transition): MUST NOT steal keyboard focus from Polkit.
    s_surf.damage_buffer(0, 0, 1280, 800);
    s_surf.commit();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.keyboard_focus, Some(p_surf.id()), "Underlying Settings repaint must NEVER steal focus from Polkit");

    // 4. Moving & clicking pointer in the center of the modal must hit Polkit (not Settings underneath) and keep focus.
    vptr.motion_absolute(10, 640, 400, 1280, 800);
    vptr.frame();
    vptr.button(20, 0x110, wl_pointer::ButtonState::Pressed);
    vptr.frame();
    vptr.button(30, 0x110, wl_pointer::ButtonState::Released);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.pointer_focus, Some(p_surf.id()), "Pointer hit-test must land on topmost Polkit overlay");
    assert_eq!(st.keyboard_focus, Some(p_surf.id()), "Clicking inside Polkit modal must keep keyboard focus on Polkit");

    // The on-screen keyboard is in front of the modal too, and a click on it types the password.
    vptr.motion_absolute(40, 640, 700, 1280, 800);
    vptr.frame();
    vptr.button(50, 0x110, wl_pointer::ButtonState::Pressed);
    vptr.frame();
    vptr.button(60, 0x110, wl_pointer::ButtonState::Released);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.pointer_focus, Some(k_surf.id()), "the on-screen keyboard is in front of the password prompt");
    assert_eq!(st.keyboard_focus, Some(p_surf.id()), "a click on it must not take the focus from the password prompt");

    // 5. Closing Polkit modal cleanly restores keyboard focus back to Settings underneath.
    p_layer.destroy();
    p_surf.destroy();
    queue.roundtrip(&mut st)?;
    assert_eq!(st.keyboard_focus, Some(s_surf.id()), "Closing Polkit modal restores focus to Settings");

    vptr.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn a_key_reaches_a_panel_at_once_while_no_window_is_open() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (dir.path().join("run"), dir.path().join("config"), dir.path().join("state"));
    let wayland_name = "wayland-neodesk-panel-key";
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue: EventQueue<OverlayFocusClient> = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut panel = OverlayFocusClient::default();
    queue.roundtrip(&mut panel)?;
    queue.roundtrip(&mut panel)?;
    let surface = panel.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let shell = panel.layer_shell.as_ref().ok_or("missing zwlr_layer_shell_v1")?;
    let overlay = zwlr_layer_shell_v1::Layer::Overlay;
    let layer = shell.get_layer_surface(&surface, None, overlay, "neodesk-power-menu".to_owned(), &qh, ());
    layer.set_size(400, 300);
    layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    surface.commit();
    queue.roundtrip(&mut panel)?;
    let file = tempfile::tempfile()?;
    file.set_len(400 * 300 * 4)?;
    let shm = panel.shm.as_ref().ok_or("missing wl_shm")?;
    let pool = shm.create_pool(std::os::fd::AsFd::as_fd(&file), 400 * 300 * 4, &qh, ());
    let buffer = pool.create_buffer(0, 400, 300, 1600, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut panel)?;
    assert_eq!(panel.keyboard_focus, Some(surface.id()));
    thread::sleep(Duration::from_millis(300)); // the frame of that commit is over: nothing else wakes the compositor

    // Only listening: a request of the panel would make the compositor send what it holds back.
    client.inject_key(28, true)?;
    client.inject_key(28, false)?;
    let sent = Instant::now();
    while panel.keys.len() < 2 && sent.elapsed() < Duration::from_secs(1) {
        if let Some(events) = queue.prepare_read() {
            let _ = events.read();
        }
        queue.dispatch_pending(&mut panel)?;
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(panel.keys, [(28, 1), (28, 0)], "Enter reached the panel within a second");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn the_launcher_keeps_the_keyboard_while_windows_open_and_close() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (dir.path().join("run"), dir.path().join("config"), dir.path().join("state"));
    let wayland_name = "wayland-neodesk-launcher-keyboard";
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    // The launcher: a layer surface that has the keyboard to itself.
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue: EventQueue<OverlayFocusClient> = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut desktop = OverlayFocusClient::default();
    queue.roundtrip(&mut desktop)?;
    queue.roundtrip(&mut desktop)?;
    let surface = desktop.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
    let shell = desktop.layer_shell.as_ref().ok_or("missing zwlr_layer_shell_v1")?;
    let overlay = zwlr_layer_shell_v1::Layer::Overlay;
    let launcher = shell.get_layer_surface(&surface, None, overlay, "neodesk-launcher".to_owned(), &qh, ());
    launcher.set_size(400, 300);
    launcher.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    surface.commit();
    queue.roundtrip(&mut desktop)?;
    let file = tempfile::tempfile()?;
    file.set_len(400 * 300 * 4)?;
    let shm = desktop.shm.as_ref().ok_or("missing wl_shm")?;
    let pool = shm.create_pool(std::os::fd::AsFd::as_fd(&file), 400 * 300 * 4, &qh, ());
    let buffer = pool.create_buffer(0, 400, 300, 1600, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut desktop)?;
    assert_eq!(desktop.keyboard_focus, Some(surface.id()));

    // An app opens a window and a second one and closes the second. The launcher draws nothing meanwhile.
    let apps = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut app_queue = apps.new_event_queue::<ProtoClient>();
    let app_qh = app_queue.handle();
    let _app_registry = apps.display().get_registry(&app_qh, ());
    let mut app = ProtoClient::default();
    app_queue.roundtrip(&mut app)?;
    let _keyboard = app.seat.as_ref().ok_or("missing wl_seat")?.get_keyboard(&app_qh, ());
    let first = map_test_window(&mut app, &mut app_queue, &app_qh, "First")?;
    let second = map_test_window(&mut app, &mut app_queue, &app_qh, "Second")?;
    assert_eq!(client.active_window()?.map(|w| w.title).as_deref(), Some("Second"), "the active window");
    second.toplevel.destroy();
    second.xdg_surface.destroy();
    second.surface.destroy();
    app_queue.roundtrip(&mut app)?;
    assert_eq!(client.active_window()?.map(|w| w.title).as_deref(), Some("First"), "the active window");
    queue.roundtrip(&mut desktop)?;
    assert_eq!((desktop.keyboard_focus.clone(), desktop.keyboard_losses), (Some(surface.id()), 0), "the launcher");
    assert_eq!(app.keyboard_focus, None, "no key goes to the app");

    // With the launcher closed the active window gets the keyboard.
    launcher.destroy();
    surface.destroy();
    queue.roundtrip(&mut desktop)?;
    app_queue.roundtrip(&mut app)?;
    assert_eq!(app.keyboard_focus, Some(first.surface.id()));

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn tiled_window_maximize_request_stays_in_gapped_tile_without_maximized_state() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime = dir.path().join("run");
    let config_home = dir.path().join("config");
    let state_home = dir.path().join("state");
    let wayland_name = "wayland-neodesk-tiled-max";
    let (mut guard, control_sock, _events_sock) =
        spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let wm = st.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();

    let surf = comp.create_surface(&qh, ());
    let xdg_surf = wm.get_xdg_surface(&surf, &qh, ());
    let toplevel = xdg_surf.get_toplevel(&qh, ());
    toplevel.set_title("Outlook".to_owned());
    toplevel.set_app_id("outlook.exe".to_owned());
    // Simulate a Win32/Office app opening with WS_MAXIMIZE -> xdg_toplevel.set_maximized().
    toplevel.set_maximized();
    surf.commit();
    queue.roundtrip(&mut st)?;
    assert!(st.configure_count >= 1, "expected initial configure");
    assert_eq!(
        st.last_configure_size,
        (1268, 788),
        "must stay inside gapped tile (1268x788), never un-gapped 1280x800"
    );
    let max_state = xdg_toplevel::State::Maximized as u32;
    let tiled_left = xdg_toplevel::State::TiledLeft as u32;
    assert!(
        !st.last_configure_states.contains(&max_state),
        "tiled window must NOT receive Maximized state (causes Win32 WS_MAXIMIZE overhang): {:?}",
        st.last_configure_states
    );
    assert!(
        st.last_configure_states.contains(&tiled_left),
        "tiled window must carry TILED_* state: {:?}",
        st.last_configure_states
    );

    // Attach matching 1268x788 buffer and request maximize again after map: must reply with configure
    // and still keep exact gapped tile dimensions without Maximized state.
    let f = tempfile::NamedTempFile::new()?;
    let (w, h) = st.last_configure_size;
    let len = i32::try_from(usize::try_from(w)? * usize::try_from(h)? * 4)?;
    f.as_file().set_len(u64::try_from(len)?)?;
    let pool = shm.create_pool(std::os::fd::AsFd::as_fd(f.as_file()), len, &qh, ());
    let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    queue.roundtrip(&mut st)?;

    let before_count = st.configure_count;
    toplevel.set_maximized();
    queue.roundtrip(&mut st)?;
    assert!(st.configure_count > before_count, "post-map set_maximized must always send a configure reply");
    assert_eq!(st.last_configure_size, (1268, 788), "post-map set_maximized must keep exact tile size 1268x788");
    assert!(
        !st.last_configure_states.contains(&max_state),
        "post-map set_maximized must NOT set Maximized on a tiled window: {:?}",
        st.last_configure_states
    );
    assert_eq!(frame_of(&client, "Outlook")?, (6, 6, 1268, 788));

    toplevel.destroy();
    xdg_surf.destroy();
    surf.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn off_workspace_capture_and_input_do_not_switch_or_move_windows() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-offws-capture";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let wm = st.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();

    // Window 1: Active workspace 1
    let surf1 = comp.create_surface(&qh, ());
    let xdg1 = wm.get_xdg_surface(&surf1, &qh, ());
    let top1 = xdg1.get_toplevel(&qh, ());
    top1.set_title("ActiveWork".to_owned());
    top1.set_app_id("org.neodesk.ActiveWork".to_owned());
    surf1.commit();
    queue.roundtrip(&mut st)?;
    let (w1, h1) = st.last_configure_size;
    let f1 = tempfile::NamedTempFile::new()?;
    let len1 = usize::try_from(w1)? * usize::try_from(h1)? * 4;
    std::io::Write::write_all(&mut f1.as_file(), &vec![0x20_u8; len1])?;
    let pool1 = shm.create_pool(std::os::fd::AsFd::as_fd(f1.as_file()), i32::try_from(len1)?, &qh, ());
    let buf1 = pool1.create_buffer(0, w1, h1, w1 * 4, wl_shm::Format::Argb8888, &qh, ());
    surf1.attach(Some(&buf1), 0, 0);
    surf1.commit();
    queue.roundtrip(&mut st)?;

    // Window 2: Background workspace 3 filled with bright teal (BGRA little-endian: 0x99, 0xcc, 0x22, 0xff)
    let surf2 = comp.create_surface(&qh, ());
    let xdg2 = wm.get_xdg_surface(&surf2, &qh, ());
    let top2 = xdg2.get_toplevel(&qh, ());
    top2.set_title("BackgroundApp".to_owned());
    top2.set_app_id("org.neodesk.BackgroundApp".to_owned());
    surf2.commit();
    queue.roundtrip(&mut st)?;
    let (w2, h2) = st.last_configure_size;
    let f2 = tempfile::NamedTempFile::new()?;
    let px_count = usize::try_from(w2)? * usize::try_from(h2)?;
    let mut bg_pixels = Vec::with_capacity(px_count * 4);
    for _ in 0..px_count {
        bg_pixels.extend_from_slice(&[0x99_u8, 0xcc, 0x22, 0xff]);
    }
    std::io::Write::write_all(&mut f2.as_file(), &bg_pixels)?;
    let pool2 = shm.create_pool(std::os::fd::AsFd::as_fd(f2.as_file()), i32::try_from(bg_pixels.len())?, &qh, ());
    let buf2 = pool2.create_buffer(0, w2, h2, w2 * 4, wl_shm::Format::Argb8888, &qh, ());
    surf2.attach(Some(&buf2), 0, 0);
    surf2.commit();
    queue.roundtrip(&mut st)?;

    // Move BackgroundApp silently onto workspace "3" while owner stays on workspace "1".
    let wins = client.windows()?;
    let bg_win = wins.iter().find(|w| w.title == "BackgroundApp").ok_or("missing BackgroundApp")?.clone();
    client.move_window_to_workspace(&bg_win, "3")?;
    queue.roundtrip(&mut st)?;

    assert_eq!(client.workspaces()?.1, "1");

    // Capture the inactive background window AND inactive workspace "3" directly to PNGs.
    let win_png = tmp.path().join("bg-window.png");
    let ws_png = tmp.path().join("ws3.png");
    let (cw, ch) = client.capture_window(&bg_win.address, &win_png)?;
    assert!(cw > 0 && ch > 0, "expected positive captured window dimensions");
    let win_bytes = std::fs::read(&win_png)?;
    assert_eq!(&win_bytes[0..8], b"\x89PNG\r\n\x1a\n", "window capture must be a valid PNG");

    let (ww, wh) = client.capture_workspace("3", None, &ws_png)?;
    assert_eq!((ww, wh), (1280, 800));
    let ws_bytes = std::fs::read(&ws_png)?;
    assert_eq!(&ws_bytes[0..8], b"\x89PNG\r\n\x1a\n", "workspace capture must be a valid PNG");
    // Uncompressed RGBA payload must contain the bright teal pixel [R=0x22, G=0xcc, B=0x99, A=0xff].
    assert!(
        ws_bytes.windows(4).any(|p| p == [0x22, 0xcc, 0x99, 0xff]),
        "background workspace 3 PNG must render BackgroundApp pixels offscreen"
    );

    // Send click, key, and text directly to BackgroundApp on workspace 3.
    client.window_click(&bg_win.address, 80.0, 80.0, 0x110)?;
    client.window_key(&bg_win.address, 28, &[])?;
    client.window_type(&bg_win.address, "hello")?;
    queue.roundtrip(&mut st)?;

    // Owner's active workspace & BackgroundApp's workspace MUST NOT have changed!
    assert_eq!(client.workspaces()?.1, "1", "active workspace must remain 1");
    let after = client.windows()?;
    let bg_after = after.iter().find(|w| w.address == bg_win.address).ok_or("missing bg_after")?;
    assert_eq!(bg_after.workspace, "3", "BackgroundApp must stay on workspace 3");
    let active = client.active_window()?.ok_or("active window missing")?;
    assert_eq!(active.title, "ActiveWork", "ActiveWork on workspace 1 must keep focus");

    top2.destroy();
    xdg2.destroy();
    surf2.destroy();
    top1.destroy();
    xdg1.destroy();
    surf1.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn background_xdg_activation_never_yanks_windows_across_workspaces() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-xdg-act";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let wm = st.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let act = st.activation.as_ref().ok_or("missing xdg_activation_v1")?.clone();
    let seat = st.seat.as_ref().ok_or("missing wl_seat")?.clone();

    let mut map_win = |title: &str,
                       fill: u8|
     -> Result<
        (wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel, tempfile::NamedTempFile),
        Box<dyn Error>,
    > {
        let surf = comp.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surf, &qh, ());
        let top = xdg.get_toplevel(&qh, ());
        top.set_title(title.to_owned());
        surf.commit();
        queue.roundtrip(&mut st)?;
        let (w, h) = st.last_configure_size;
        let f = tempfile::NamedTempFile::new()?;
        let len = usize::try_from(w)? * usize::try_from(h)? * 4;
        std::io::Write::write_all(&mut f.as_file(), &vec![fill; len])?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(f.as_file()), i32::try_from(len)?, &qh, ());
        let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        surf.attach(Some(&buf), 0, 0);
        surf.commit();
        queue.roundtrip(&mut st)?;
        Ok((surf, xdg, top, f))
    };

    let (surf1, xdg1, top1, _f1) = map_win("ActiveTerm", 0x20)?;
    let (surf2, xdg2, top2, _f2) = map_win("BgBrowser", 0x40)?;

    let wins = client.windows()?;
    let bg_win = wins.iter().find(|w| w.title == "BgBrowser").ok_or("missing BgBrowser")?.clone();
    client.move_window_to_workspace(&bg_win, "2")?;
    queue.roundtrip(&mut st)?;
    assert_eq!(client.workspaces()?.1, "1");

    let mut activate_with =
        |serial: Option<u32>, src: Option<&wl_surface::WlSurface>, target: &wl_surface::WlSurface| -> TestResult {
            st.last_activation_token = None;
            let tok = act.get_activation_token(&qh, ());
            if let Some(s) = serial {
                tok.set_serial(s, &seat);
            }
            if let Some(surf) = src {
                tok.set_surface(surf);
            }
            tok.commit();
            queue.roundtrip(&mut st)?;
            let token = st.last_activation_token.clone().ok_or("missing activation token")?;
            act.activate(token, target);
            queue.roundtrip(&mut st)?;
            Ok(())
        };

    let bg_ws = || -> Result<String, Box<dyn Error>> {
        Ok(client.windows()?.into_iter().find(|w| w.address == bg_win.address).ok_or("missing bg")?.workspace)
    };

    // 1) Un-serialed activation (e.g. Chrome/Electron automated tab focus) must NEVER yank BgBrowser or switch workspaces.
    activate_with(None, None, &surf2)?;
    assert_eq!(client.workspaces()?.1, "1", "un-serialed activation must not switch workspaces");
    assert_eq!(bg_ws()?, "2", "un-serialed activation must never pull BgBrowser onto workspace 1");

    // 2) Activation initiated from a hidden workspace surface (BgBrowser on ws 2) must also be ignored.
    activate_with(Some(42), Some(&surf2), &surf2)?;
    assert_eq!(client.workspaces()?.1, "1", "background-workspace activation must not steal active workspace");
    assert_eq!(bg_ws()?, "2", "background-workspace activation must keep BgBrowser on workspace 2");

    // 3) Cross-workspace activation from ActiveTerm on ws 1 targeting BgBrowser on ws 2 (H180):
    // keep ws 1 focused, keep BgBrowser on ws 2, mark ws 2 urgent, and clear urgency on visit.
    activate_with(Some(99), Some(&surf1), &surf2)?;
    let (ws_list, active_ws) = client.workspaces()?;
    assert_eq!(active_ws, "1", "H180 cross-workspace activation must never hijack the active workspace");
    assert!(ws_list.iter().any(|w| w.name == "2" && w.urgent), "target workspace 2 must be marked urgent: {ws_list:?}");
    assert_eq!(bg_ws()?, "2", "BgBrowser must stay on workspace 2 instead of being yanked to workspace 1");
    client.switch_workspace("2")?;
    queue.roundtrip(&mut st)?;
    let (ws_after, active_after) = client.workspaces()?;
    assert_eq!(active_after, "2");
    assert!(
        ws_after.iter().any(|w| w.name == "2" && !w.urgent),
        "visiting workspace 2 must clear urgency: {ws_after:?}"
    );

    top2.destroy();
    xdg2.destroy();
    surf2.destroy();
    top1.destroy();
    xdg1.destroy();
    surf1.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

impl ProtoClient {
    fn map_shm_toplevel(
        &mut self,
        queue: &mut EventQueue<Self>,
        title: &str,
        fill: u8,
    ) -> Result<
        (wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel, tempfile::NamedTempFile),
        Box<dyn Error>,
    > {
        let qh = queue.handle();
        let comp = self.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
        let shm = self.shm.as_ref().ok_or("missing wl_shm")?.clone();
        let wm = self.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
        let surf = comp.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surf, &qh, ());
        let top = xdg.get_toplevel(&qh, ());
        top.set_title(title.to_owned());
        surf.commit();
        queue.roundtrip(self)?;
        let (w, h) = self.last_configure_size;
        let f = tempfile::NamedTempFile::new()?;
        let len = usize::try_from(w)? * usize::try_from(h)? * 4;
        std::io::Write::write_all(&mut f.as_file(), &vec![fill; len])?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(f.as_file()), i32::try_from(len)?, &qh, ());
        let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
        surf.attach(Some(&buf), 0, 0);
        surf.commit();
        queue.roundtrip(self)?;
        Ok((surf, xdg, top, f))
    }

    /// Open a menu over the window `parent`.
    fn open_menu(
        &mut self,
        queue: &mut EventQueue<Self>,
        parent: &xdg_surface::XdgSurface,
    ) -> Result<(wl_surface::WlSurface, tempfile::NamedTempFile), Box<dyn Error>> {
        const SIDE: i32 = 40;
        let qh = queue.handle();
        let wm = self.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
        let place = wm.create_positioner(&qh, ());
        place.set_size(SIDE, SIDE);
        place.set_anchor_rect(0, 0, 1, 1);
        let surface = self.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surface, &qh, ());
        xdg.get_popup(Some(parent), &place, &qh, ());
        surface.commit();
        queue.roundtrip(self)?;
        let file = tempfile::NamedTempFile::new()?;
        let len = SIDE * SIDE * 4;
        std::io::Write::write_all(&mut file.as_file(), &vec![0x50; usize::try_from(len)?])?;
        let shm = self.shm.as_ref().ok_or("missing wl_shm")?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(file.as_file()), len, &qh, ());
        let buffer = pool.create_buffer(0, SIDE, SIDE, SIDE * 4, wl_shm::Format::Argb8888, &qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        queue.roundtrip(self)?;
        Ok((surface, file))
    }
}

#[test]
fn modern_wayland_protocols_advertised_fifo_releases_and_bell_marks_urgent() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-modern-protos";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;

    // 1) Verify all newly wired modern Wayland protocol globals are advertised to normal Wayland clients
    //    (while `zwp_xwayland_keyboard_grab_manager_v1` stays security-filtered exclusively to XWayland).
    for required in [
        "wp_fifo_manager_v1",
        "wp_commit_timing_manager_v1",
        "zwp_tablet_manager_v2",
        "zxdg_exporter_v2",
        "zxdg_importer_v2",
        "xdg_toplevel_icon_manager_v1",
        "xdg_toplevel_tag_manager_v1",
        "xdg_system_bell_v1",
        "wp_security_context_manager_v1",
        "zwp_input_method_manager_v2",
    ] {
        assert!(
            st.advertised_globals.iter().any(|g| g == required),
            "missing required Wayland protocol global '{required}' in {:?}",
            st.advertised_globals
        );
    }
    assert!(
        !st.advertised_globals.iter().any(|g| g == "zwp_xwayland_keyboard_grab_manager_v1"),
        "XWayland keyboard grab global must stay restricted to the trusted XWayland client"
    );

    let fifo_mgr = st.fifo_mgr.as_ref().ok_or("missing wp_fifo_manager_v1")?.clone();
    let bell = st.system_bell.as_ref().ok_or("missing xdg_system_bell_v1")?.clone();
    let tag_mgr = st.toplevel_tag_mgr.as_ref().ok_or("missing xdg_toplevel_tag_manager_v1")?.clone();

    let (surf1, xdg1, top1, _f1) = st.map_shm_toplevel(&mut queue, "FifoClient", 0x30)?;
    let (surf2, xdg2, top2, _f2) = st.map_shm_toplevel(&mut queue, "BellClient", 0x60)?;

    // 2) Exercise xdg_toplevel_tag_v1 cleanly (no protocol error).
    tag_mgr.set_toplevel_tag(&top1, "main-editor".to_owned());
    tag_mgr.set_toplevel_description(&top1, "Primary workspace editor".to_owned());

    // 3) Exercise wp_fifo_v1 barrier queueing & release: queue a barrier commit then a gated commit
    //    that updates the window title; the compositor must release the barrier on frame completion.
    let fifo = fifo_mgr.get_fifo(&surf1, &qh, ());
    fifo.set_barrier();
    surf1.commit();
    queue.roundtrip(&mut st)?;
    fifo.wait_barrier();
    top1.set_title("FifoReleased".to_owned());
    surf1.commit();
    queue.roundtrip(&mut st)?;

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut released = false;
    while Instant::now() < deadline {
        if client.windows()?.iter().any(|w| w.title == "FifoReleased") {
            released = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(released, "wp_fifo_v1 wait_barrier commit must be released on frame tick (never stall)");

    // 4) Move BellClient to inactive workspace 2 and ring xdg_system_bell_v1: workspace 2 must be
    //    marked urgent without stealing focus from workspace 1, and visiting 2 clears urgency.
    let bell_win = client.windows()?.into_iter().find(|w| w.title == "BellClient").ok_or("missing BellClient")?;
    client.move_window_to_workspace(&bell_win, "2")?;
    queue.roundtrip(&mut st)?;
    bell.ring(Some(&surf2));
    queue.roundtrip(&mut st)?;
    let (ws_list, active_ws) = client.workspaces()?;
    assert_eq!(active_ws, "1", "xdg_system_bell_v1 must never hijack active workspace");
    assert!(ws_list.iter().any(|w| w.name == "2" && w.urgent), "background bell must mark workspace 2 urgent");
    client.switch_workspace("2")?;
    queue.roundtrip(&mut st)?;
    assert!(client.workspaces()?.0.iter().any(|w| w.name == "2" && !w.urgent), "visiting ws 2 clears bell urgency");

    fifo.destroy();
    top2.destroy();
    xdg2.destroy();
    surf2.destroy();
    top1.destroy();
    xdg1.destroy();
    surf1.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Wait until `count` pictures were shown, and say how many were. It asks the compositor for nothing but an answer, so
/// nothing that it sends can set a picture free that waits.
fn wait_for_pictures(
    st: &mut ProtoClient,
    queue: &mut EventQueue<ProtoClient>,
    count: usize,
) -> Result<usize, Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while st.pictures_shown < count && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
        queue.roundtrip(st)?;
    }
    Ok(st.pictures_shown)
}

/// Send `count` pictures at once, each one to be shown after the one before, as a Vulkan program with `VSync` does. Say
/// how many were shown, and how long that took.
fn send_pictures_ahead(
    st: &mut ProtoClient,
    queue: &mut EventQueue<ProtoClient>,
    surface: &wl_surface::WlSurface,
    count: usize,
) -> Result<(usize, Duration), Box<dyn Error>> {
    let qh = queue.handle();
    let fifo = st.fifo_mgr.as_ref().ok_or("missing wp_fifo_manager_v1")?.get_fifo(surface, &qh, ());
    st.pictures_shown = 0;
    let start = Instant::now();
    for _ in 0..count {
        surface.frame(&qh, ());
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        fifo.set_barrier();
        fifo.wait_barrier();
        surface.commit();
    }
    let shown = wait_for_pictures(st, queue, count)?;
    fifo.destroy();
    Ok((shown, start.elapsed()))
}

/// A Vulkan program with `VSync` must go on by itself: in its window and its menus at the pace of the screen, and when
/// nobody sees it as well, but slowly.
#[test]
fn every_picture_that_waits_for_the_one_before_is_shown() -> TestResult {
    const PICTURES: usize = 6;
    /// Less than this between two pictures is no pace for a window that nobody sees.
    const SLOW: Duration = Duration::from_millis(100);
    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-fifo";
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;
    let (window, xdg, _toplevel, _file) = st.map_shm_toplevel(&mut queue, "VSync", 0x30)?;
    let (menu, _menu_file) = st.open_menu(&mut queue, &xdg)?;
    for (name, surface) in [("window", &window), ("menu", &menu)] {
        let (shown, _) = send_pictures_ahead(&mut st, &mut queue, surface, PICTURES)?;
        assert_eq!(shown, PICTURES, "the {name} stopped after {shown} of {PICTURES} pictures");
    }

    let output = st.output.as_ref().ok_or("missing wl_output")?;
    let power = st.power_mgr.as_ref().ok_or("missing zwlr_output_power_manager_v1")?.get_output_power(output, &qh, ());
    let windows = client.windows()?;
    let on_desktop = windows.first().ok_or("no window")?;
    for unseen in ["minimized", "on a screen that is off"] {
        if unseen == "minimized" {
            client.minimise_window(on_desktop)?;
        } else {
            client.restore_window(on_desktop)?;
            power.set_mode(zwlr_output_power_v1::Mode::Off);
        }
        queue.roundtrip(&mut st)?;
        let (shown, took) = send_pictures_ahead(&mut st, &mut queue, &window, PICTURES)?;
        assert_eq!(shown, PICTURES, "the window that is {unseen} stopped after {shown} of {PICTURES} pictures");
        assert!(took > SLOW * u32::try_from(PICTURES - 2)?, "{PICTURES} pictures in {took:?}, and it is {unseen}");
    }

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// A video player can send a picture ahead and say when it is for. It is shown then, not before, and also when nothing
/// else on the screen changes. A time that makes no sense does no harm.
#[test]
fn a_picture_for_a_certain_time_is_shown_at_that_time() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-commit-timing";
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;
    let timing_mgr = st.timing_mgr.as_ref().ok_or("missing wp_commit_timing_manager_v1")?.clone();

    let (window, _xdg, _toplevel, _file) = st.map_shm_toplevel(&mut queue, "Player", 0x30)?;
    let timer = timing_mgr.get_timer(&window, &qh, ());
    let clock = smithay::utils::Clock::<smithay::utils::Monotonic>::new();
    let due = Duration::from(clock.now()) + Duration::from_millis(400);
    let seconds = due.as_secs();
    timer.set_timestamp(u32::try_from(seconds >> 32)?, u32::try_from(seconds & 0xffff_ffff)?, due.subsec_nanos());
    window.frame(&qh, ());
    window.damage_buffer(0, 0, i32::MAX, i32::MAX);
    window.commit();
    let shown = wait_for_pictures(&mut st, &mut queue, 1)?;
    let at = Duration::from(clock.now());
    assert_eq!(shown, 1, "the picture for a certain time was never shown");
    // Without a real screen a picture is shown as soon as it is taken, and that is after the refresh before its time.
    let refresh = Duration::from_millis(17);
    assert!(at + refresh >= due, "the picture came {:?} too early", due.saturating_sub(at));

    for (high, nanos) in [(u32::MAX, u32::MAX), (u32::MAX, 0), (i32::MAX.cast_unsigned(), 0), (0, 0)] {
        timer.set_timestamp(high, u32::MAX, nanos);
        window.commit();
        queue.roundtrip(&mut st)?;
    }
    assert!(guard.child.try_wait()?.is_none(), "the compositor ended over a time that makes no sense");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn security_context_isolates_sandboxed_clients_and_zero_alpha_never_tiles() -> TestResult {
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixListener;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-secctx";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    // 1) Host client binds wp_security_context_manager_v1 and wp_alpha_modifier_v1.
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let mut st = ProtoClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;

    let sec_mgr = st.security_ctx_mgr.as_ref().ok_or("missing wp_security_context_manager_v1")?.clone();
    let alpha_mgr = st.alpha_mgr.as_ref().ok_or("missing wp_alpha_modifier_v1")?.clone();

    // 2) Create a real Flatpak-style sandboxed listener socket + close_fd pair.
    let sandbox_sock = runtime.join("sandbox-client.sock");
    let listener = UnixListener::bind(&sandbox_sock)?;
    let (close_read, _close_write) = UnixStream::pair()?;
    let sec_ctx = sec_mgr.create_listener(listener.as_fd(), close_read.as_fd(), &qh, ());
    sec_ctx.set_sandbox_engine("flatpak".to_owned());
    sec_ctx.set_app_id("org.example.Sandboxed".to_owned());
    sec_ctx.set_instance_id("inst-1".to_owned());
    sec_ctx.commit();
    queue.roundtrip(&mut st)?;

    // 3) Connect a sandboxed client through the security-context listener and inspect its globals.
    let sb_conn = Connection::from_socket(UnixStream::connect(&sandbox_sock)?)?;
    let mut sb_queue = sb_conn.new_event_queue::<ProtoClient>();
    let sb_qh = sb_queue.handle();
    let mut sb_st = ProtoClient::default();
    let _sb_reg = sb_conn.display().get_registry(&sb_qh, ());
    sb_queue.roundtrip(&mut sb_st)?;

    assert!(sb_st.advertised_globals.iter().any(|g| g == "wl_compositor"), "sandboxed client must get wl_compositor");
    for restricted in [
        "wp_security_context_manager_v1",
        "zwp_input_method_manager_v2",
        "ext_session_lock_manager_v1",
        "zwlr_data_control_manager_v1",
        "ext_data_control_manager_v1",
        "zwp_virtual_keyboard_manager_v1",
    ] {
        assert!(
            !sb_st.advertised_globals.iter().any(|g| g == restricted),
            "sandboxed security-context client must NOT see privileged global '{restricted}'"
        );
    }

    // 4) Map a normal window on the host client, then map a zero-alpha (`multiplier = 0`) surface:
    //    the zero-alpha surface must NEVER split the workspace in half.
    let window_width = |title: &str| -> Result<i32, Box<dyn Error>> {
        Ok(client
            .wire_windows()?
            .into_iter()
            .find(|w| w.title == title)
            .ok_or_else(|| format!("missing {title}"))?
            .width)
    };
    let (surf1, xdg1, top1, _f1) = st.map_shm_toplevel(&mut queue, "PrimaryApp", 0x40)?;
    let w_before = window_width("PrimaryApp")?;

    let (surf_invis, xdg_invis, top_invis, _f_invis) = st.map_shm_toplevel(&mut queue, "InvisibleHelper", 0x20)?;
    let alpha_surf = alpha_mgr.get_surface(&surf_invis, &qh, ());
    alpha_surf.set_multiplier(0);
    surf_invis.commit();
    queue.roundtrip(&mut st)?;

    let w_after = window_width("PrimaryApp")?;
    assert_eq!(w_after, w_before, "wp_alpha_modifier_v1 multiplier=0 window must not steal a tiling cell");

    alpha_surf.destroy();
    top_invis.destroy();
    xdg_invis.destroy();
    surf_invis.destroy();
    top1.destroy();
    xdg1.destroy();
    surf1.destroy();
    sec_ctx.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

impl Dispatch<xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
        _: xdg_toplevel_icon_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_toplevel_icon_v1::XdgToplevelIconV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &xdg_toplevel_icon_v1::XdgToplevelIconV1,
        _: xdg_toplevel_icon_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[test]
fn xdg_toplevel_icon_abrupt_client_disconnect_never_panics_compositor() -> TestResult {
    use std::os::fd::AsFd;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-icon-disconnect";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    // Repeat 25 abrupt client disconnects after attaching an xdg_toplevel_icon_v1 wl_shm buffer:
    // libwayland-server tears down resources in hash-table order during `wl_client_destroy`, so
    // `wl_buffer` is frequently destroyed before `xdg_toplevel_icon_v1`. The compositor must never panic.
    for iter in 0..25 {
        let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
        let mut queue = conn.new_event_queue::<ProtoClient>();
        let qh = queue.handle();
        let mut st = ProtoClient::default();
        let _reg = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut st)?;

        let icon_mgr = st.toplevel_icon_mgr.as_ref().ok_or("missing xdg_toplevel_icon_manager_v1")?.clone();
        let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
        let (surf, _xdg, top, _main_file) = st.map_shm_toplevel(&mut queue, &format!("IconClient{iter}"), 0x33)?;

        // Create a 32x32 square wl_shm icon buffer and attach it via xdg_toplevel_icon_v1.
        let icon_file = tempfile::NamedTempFile::new()?;
        let icon_bytes = vec![0xAA_u8; 32 * 32 * 4];
        std::io::Write::write_all(&mut icon_file.as_file(), &icon_bytes)?;
        let pool = shm.create_pool(icon_file.as_file().as_fd(), i32::try_from(icon_bytes.len())?, &qh, ());
        let icon_buf = pool.create_buffer(0, 32, 32, 32 * 4, wl_shm::Format::Argb8888, &qh, ());

        let icon = icon_mgr.create_icon(&qh, ());
        icon.add_buffer(&icon_buf, 1);
        icon_mgr.set_icon(&top, Some(&icon));
        surf.commit();
        queue.roundtrip(&mut st)?;

        // Abruptly close the Wayland socket without destroying icon/buffer first (mimics killed Wine/Electron app).
        drop(queue);
        drop(conn);
        // Verify the compositor is still alive and responsive after teardown.
        let _ = client.windows()?;
    }

    assert!(
        guard.child.try_wait()?.is_none(),
        "compositor must remain alive after 25 abrupt toplevel-icon disconnects"
    );
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// What one `wl_pointer.frame` says about vertical scrolling.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct VerticalScroll {
    source: Option<wl_pointer::AxisSource>,
    px: f64,
    units: i32,
    stopped: bool,
}

#[derive(Default)]
struct SmoothScrollClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    vptr_mgr: Option<ZwlrVirtualPointerManagerV1>,
    configured: bool,
    /// The scrolling of each `wl_pointer.frame`, and what came of the next one so far.
    scrolls: Vec<VerticalScroll>,
    scroll: VerticalScroll,
    /// Serial of the last button press.
    press_serial: Option<u32>,
    data_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    /// `wl_surface.frame` callbacks that came.
    frames: usize,
    /// How many drags were canceled, and how many ended with a drop.
    drags_canceled: usize,
    drops: usize,
    dialogs: Option<xdg_wm_dialog_v1::XdgWmDialogV1>,
    /// The surface under the pointer.
    pointer_focus: Option<wayland_client::backend::ObjectId>,
    /// The size each window was asked for last.
    sizes: std::collections::HashMap<wayland_client::backend::ObjectId, (i32, i32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(reg.bind(name, version.min(5), qh, ())),
                "wl_shm" => state.shm = Some(reg.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(reg.bind(name, version.min(2), qh, ())),
                "wl_seat" => state.seat = Some(reg.bind(name, version.min(8), qh, ())),
                "xdg_wm_dialog_v1" => state.dialogs = Some(reg.bind(name, 1, qh, ())),
                "zwlr_virtual_pointer_manager_v1" => state.vptr_mgr = Some(reg.bind(name, version.min(2), qh, ())),
                "wl_data_device_manager" => state.data_manager = Some(reg.bind(name, version.min(3), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for SmoothScrollClient {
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
impl Dispatch<wl_surface::WlSurface, ()> for SmoothScrollClient {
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
impl Dispatch<wl_shm::WlShm, ()> for SmoothScrollClient {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            answer_ping(wm, serial, conn);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            state.configured = true;
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        toplevel: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            state.sizes.insert(toplevel.id(), (width, height));
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities: wayland_client::WEnum::Value(caps) } = event
            && caps.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(qh, ()));
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Axis {
                axis: wayland_client::WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                state.scroll.px += value;
            }
            wl_pointer::Event::AxisSource { axis_source } => {
                state.scroll.source = axis_source.into_result().ok();
            }
            wl_pointer::Event::AxisValue120 {
                axis: wayland_client::WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value120,
            } => {
                state.scroll.units += value120;
            }
            wl_pointer::Event::AxisStop {
                axis: wayland_client::WEnum::Value(wl_pointer::Axis::VerticalScroll),
                ..
            } => {
                state.scroll.stopped = true;
            }
            wl_pointer::Event::Enter { surface, .. } => state.pointer_focus = Some(surface.id()),
            wl_pointer::Event::Leave { .. } => state.pointer_focus = None,
            wl_pointer::Event::Frame => {
                let scroll = std::mem::take(&mut state.scroll);
                if scroll != VerticalScroll::default() {
                    state.scrolls.push(scroll);
                }
            }
            wl_pointer::Event::Button {
                serial,
                state: wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                state.press_serial = Some(serial);
            }
            _ => {}
        }
    }
}
impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ZwlrVirtualPointerV1, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_data_device_manager::WlDataDeviceManager, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &wl_data_device_manager::WlDataDeviceManager,
        _: wl_data_device_manager::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_data_source::WlDataSource, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Cancelled => state.drags_canceled += 1,
            wl_data_source::Event::DndDropPerformed => state.drops += 1,
            _ => {}
        }
    }
}
impl Dispatch<wl_data_offer::WlDataOffer, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        _: wl_data_offer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_data_device::WlDataDevice, ()> for SmoothScrollClient {
    fn event(
        _: &mut Self,
        _: &wl_data_device::WlDataDevice,
        _: wl_data_device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Self, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ())
    ]);
}
impl Dispatch<wl_callback::WlCallback, ()> for SmoothScrollClient {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.frames += 1;
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one drag to a drop, one that is canceled
fn the_picture_of_a_drag_follows_the_pointer_until_the_drop() -> TestResult {
    use std::os::fd::AsFd as _;
    use std::os::unix::fs::FileExt as _;

    const GREEN: [u8; 4] = [0x30, 0xc0, 0x20, 0xff]; // blue, green, red
    const BTN_LEFT: u32 = 0x110;
    const KEY_ESC: u32 = 1;
    const FULL: i32 = 1280 * 800 * 4;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-drag-picture";
    let (mut guard, control_sock, _) = spawn_headless_with(
        &runtime,
        &config_home,
        &state_home,
        wayland_name,
        "1",
        &["--output", "1280x800@1"].repeat(2),
    )?;
    let socket_path = runtime.join(wayland_name);
    let conn = Connection::from_socket(UnixStream::connect(&socket_path)?)?;
    let mut queue = conn.new_event_queue::<SmoothScrollClient>();
    let qh = queue.handle();
    let mut st = SmoothScrollClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;
    queue.roundtrip(&mut st)?;
    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let vptr = st.vptr_mgr.as_ref().ok_or("missing vptr_mgr")?.create_virtual_pointer(None, &qh, ());

    // A black window, and a green picture of 100 x 40.
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(FULL + 100 * 40 * 4)?)?;
    file.write_all_at(&GREEN.repeat(100 * 40), u64::try_from(FULL)?)?;
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?;
    let pool = shm.create_pool(file.as_fd(), FULL + 100 * 40 * 4, &qh, ());
    let surf = comp.create_surface(&qh, ());
    let wm = st.wm_base.as_ref().ok_or("missing xdg_wm_base")?;
    let _toplevel = wm.get_xdg_surface(&surf, &qh, ()).get_toplevel(&qh, ());
    surf.commit();
    queue.roundtrip(&mut st)?;
    surf.attach(Some(&pool.create_buffer(0, 1280, 800, 1280 * 4, wl_shm::Format::Xrgb8888, &qh, ())), 0, 0);
    surf.commit();
    queue.roundtrip(&mut st)?;

    let to = |x: u32, y: u32| {
        vptr.motion_absolute(10, x, y, 1280, 800);
        vptr.frame();
    };
    // Where the picture's corners are on a monitor, None when it is not there.
    let shown_on = |output: &str| -> Result<Option<[usize; 4]>, Box<dyn Error>> {
        let shot = screencopy_blocking(&socket_path, output, None, false)?;
        let (greens, _) = shot.pixels.as_chunks::<4>();
        let at = |i: usize| (i % 1280, i / 1280);
        let green: Vec<_> =
            greens.iter().enumerate().filter(|(_, p)| p[..3] == GREEN[..3]).map(|(i, _)| at(i)).collect();
        let (Some(first), Some(last)) = (green.first(), green.last()) else { return Ok(None) };
        assert_eq!(green.len(), (last.0 - first.0 + 1) * 40, "all of it, from {first:?} to {last:?}");
        Ok(Some([first.0, first.1, last.0, last.1]))
    };
    let shown = || shown_on("HEADLESS-1");

    to(300, 400);
    vptr.button(11, BTN_LEFT, wl_pointer::ButtonState::Pressed);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    let manager = st.data_manager.as_ref().ok_or("missing wl_data_device_manager")?.clone();
    let source = manager.create_data_source(&qh, ());
    source.offer("text/plain".to_owned());
    let device = manager.get_data_device(st.seat.as_ref().ok_or("missing wl_seat")?, &qh, ());
    let picture = comp.create_surface(&qh, ());
    device.start_drag(Some(&source), &surf, Some(&picture), st.press_serial.ok_or("the window got no click")?);
    picture.attach(Some(&pool.create_buffer(FULL, 100, 40, 400, wl_shm::Format::Argb8888, &qh, ())), 0, 0);
    picture.damage_buffer(0, 0, 100, 40);
    picture.frame(&qh, ());
    picture.commit();
    queue.roundtrip(&mut st)?;
    assert_eq!(shown()?, Some([300, 400, 399, 439]), "at the pointer");
    let deadline = Instant::now() + Duration::from_secs(2);
    while st.frames == 0 && Instant::now() < deadline {
        queue.roundtrip(&mut st)?;
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(st.frames, 1, "the app can go on drawing the picture");

    to(700, 200);
    queue.roundtrip(&mut st)?;
    assert_eq!(shown()?, Some([700, 200, 799, 239]), "it follows the pointer");
    picture.offset(-30, -10);
    picture.commit();
    queue.roundtrip(&mut st)?;
    assert_eq!(shown()?, Some([670, 190, 769, 229]), "the app moves it: the point it was taken at");
    to(1270, 200);
    queue.roundtrip(&mut st)?;
    assert_eq!(shown()?, Some([1240, 190, 1279, 229]), "the left part of it at the edge to the next monitor");
    assert_eq!(shown_on("HEADLESS-2")?, Some([0, 190, 59, 229]), "and the rest there");
    to(700, 200);
    queue.roundtrip(&mut st)?;
    assert_eq!(shown_on("HEADLESS-2")?, None);

    vptr.button(12, BTN_LEFT, wl_pointer::ButtonState::Released);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    assert_eq!(shown()?, None, "gone with the drop");

    // Esc cancels the next one: at once, and letting go of the button drops nothing.
    let client = NeoDeskComp::new(&control_sock);
    vptr.button(13, BTN_LEFT, wl_pointer::ButtonState::Pressed);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    let source = manager.create_data_source(&qh, ());
    source.offer("text/plain".to_owned());
    let picture = comp.create_surface(&qh, ());
    device.start_drag(Some(&source), &surf, Some(&picture), st.press_serial.ok_or("the window got no click")?);
    picture.attach(Some(&pool.create_buffer(FULL, 100, 40, 400, wl_shm::Format::Argb8888, &qh, ())), 0, 0);
    picture.commit();
    (st.drags_canceled, st.drops) = (0, 0);
    queue.roundtrip(&mut st)?;
    assert_eq!(shown()?, Some([700, 200, 799, 239]));
    client.inject_key(KEY_ESC, true)?;
    client.inject_key(KEY_ESC, false)?;
    queue.roundtrip(&mut st)?;
    assert_eq!((shown()?, st.drags_canceled, st.drops), (None, 1, 0));
    vptr.button(14, BTN_LEFT, wl_pointer::ButtonState::Released);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    assert_eq!((st.drags_canceled, st.drops), (1, 0), "it was over before the button was let go");

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The steps of one turn of the wheel, up to the one that makes them `done`.
fn wait_for_scroll(
    queue: &mut EventQueue<SmoothScrollClient>,
    st: &mut SmoothScrollClient,
    done: impl Fn(&[VerticalScroll]) -> bool,
) -> Result<Vec<VerticalScroll>, Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !done(&st.scrolls) {
        queue.roundtrip(st)?;
        thread::sleep(Duration::from_millis(12));
    }
    // Nothing may come after the end.
    thread::sleep(Duration::from_millis(60));
    queue.roundtrip(st)?;
    Ok(std::mem::take(&mut st.scrolls))
}

#[test]
fn smooth_scroll_default_on_eases_wheel_and_live_reloads_off() -> TestResult {
    use std::os::fd::AsFd;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-smooth-scroll";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<SmoothScrollClient>();
    let qh = queue.handle();
    let mut st = SmoothScrollClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let wm = st.wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let vptr = st.vptr_mgr.as_ref().ok_or("missing vptr_mgr")?.create_virtual_pointer(None, &qh, ());

    // Map a full-screen toplevel to receive pointer wheel events.
    let surf = comp.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surf, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("SmoothScrollApp".to_owned());
    surf.commit();
    queue.roundtrip(&mut st)?;

    let f = tempfile::NamedTempFile::new()?;
    let len = 640_i32 * 480 * 4;
    f.as_file().set_len(u64::try_from(len)?)?;
    let pool = shm.create_pool(f.as_file().as_fd(), len, &qh, ());
    let buf = pool.create_buffer(0, 640, 480, 640 * 4, wl_shm::Format::Argb8888, &qh, ());
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    queue.roundtrip(&mut st)?;

    // Place virtual pointer over the mapped toplevel.
    vptr.motion_absolute(10, 320, 240, 1280, 800);
    vptr.frame();
    queue.roundtrip(&mut st)?;

    let units = |scrolls: &[VerticalScroll]| scrolls.iter().map(|s| s.units).sum::<i32>();

    // 1. Smooth scrolling is on by default: three clicks (45 px) come in many small steps, and all of them arrive.
    //    Programs have two requests for it (#404). Each step is one of a wheel: wheel units, pixels to match, and no
    //    stop. GTK takes pixels without units for a finger, and waits for it to lift (#406).
    for in_clicks in [false, true] {
        if in_clicks {
            vptr.axis_discrete(300, wl_pointer::Axis::VerticalScroll, 45.0, 3);
        } else {
            vptr.axis(20, wl_pointer::Axis::VerticalScroll, 45.0);
        }
        vptr.frame();
        let scrolls = wait_for_scroll(&mut queue, &mut st, |scrolls| units(scrolls) >= 360)?;
        assert!(scrolls.len() >= 4, "smooth scrolling needs steps (in clicks: {in_clicks}): {scrolls:?}");
        for scroll in &scrolls {
            assert!(
                scroll.source == Some(wl_pointer::AxisSource::Wheel)
                    && scroll.units != 0
                    && !scroll.stopped
                    && (scroll.px - f64::from(scroll.units) / 8.0).abs() < 0.01,
                "not a step of a wheel (in clicks: {in_clicks}): {scroll:?}"
            );
        }
        assert_eq!(units(&scrolls), 360, "in clicks: {in_clicks}");
        let px: f64 = scrolls.iter().map(|s| s.px).sum();
        assert!((px - 45.0).abs() < 0.01, "45 px became {px} (in clicks: {in_clicks})");
    }

    // 2. A finger passes as it is, and its end arrives.
    vptr.axis_source(wl_pointer::AxisSource::Finger);
    vptr.axis(400, wl_pointer::Axis::VerticalScroll, 7.0);
    vptr.frame();
    vptr.axis_source(wl_pointer::AxisSource::Finger);
    vptr.axis_stop(410, wl_pointer::Axis::VerticalScroll);
    vptr.frame();
    let finger = VerticalScroll { source: Some(wl_pointer::AxisSource::Finger), ..VerticalScroll::default() };
    assert_eq!(
        wait_for_scroll(&mut queue, &mut st, |scrolls| scrolls.iter().any(|s| s.stopped))?,
        [VerticalScroll { px: 7.0, ..finger }, VerticalScroll { stopped: true, ..finger }]
    );

    // 3. Turned off in the settings, and read again: the same turn arrives in one piece, with its clicks.
    let settings_dir = state_home.join("neodesk");
    std::fs::create_dir_all(&settings_dir)?;
    std::fs::write(settings_dir.join("hyprland-settings.json"), r#"{"config":{"input":{"smooth_scroll":false}}}"#)?;
    client.reload_config()?;
    for in_clicks in [false, true] {
        if in_clicks {
            vptr.axis_discrete(600, wl_pointer::Axis::VerticalScroll, 45.0, 3);
        } else {
            vptr.axis(500, wl_pointer::Axis::VerticalScroll, 45.0);
        }
        vptr.frame();
        let whole =
            VerticalScroll { source: Some(wl_pointer::AxisSource::Wheel), px: 45.0, units: 360, stopped: false };
        assert_eq!(
            wait_for_scroll(&mut queue, &mut st, |scrolls| !scrolls.is_empty())?,
            [whole],
            "in clicks: {in_clicks}"
        );
    }

    top.destroy();
    xdg.destroy();
    surf.destroy();
    vptr.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[derive(Default)]
struct InjectKeyClient {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    lock_mgr: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    keys: Vec<(u32, u32)>,
    /// The keys that were down when a window got the keyboard the last time.
    held: Vec<u32>,
    /// How often one of its windows was asked to close.
    asked_to_close: u32,
    locked: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for InjectKeyClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(reg.bind(name, version.min(5), qh, ())),
                "wl_shm" => state.shm = Some(reg.bind(name, 1, qh, ())),
                "xdg_wm_base" => state.wm_base = Some(reg.bind(name, version.min(2), qh, ())),
                "wl_seat" => state.seat = Some(reg.bind(name, version.min(8), qh, ())),
                "ext_session_lock_manager_v1" => state.lock_mgr = Some(reg.bind(name, 1, qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for InjectKeyClient {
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
impl Dispatch<wl_surface::WlSurface, ()> for InjectKeyClient {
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
impl Dispatch<wl_shm::WlShm, ()> for InjectKeyClient {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for InjectKeyClient {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<wl_buffer::WlBuffer, ()> for InjectKeyClient {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for InjectKeyClient {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            answer_ping(wm, serial, conn);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for InjectKeyClient {
    fn event(
        _: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for InjectKeyClient {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, xdg_toplevel::Event::Close) {
            state.asked_to_close += 1;
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for InjectKeyClient {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities: wayland_client::WEnum::Value(caps) } = event
            && caps.contains(wl_seat::Capability::Keyboard)
            && state.keyboard.is_none()
        {
            state.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for InjectKeyClient {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key { key, state: wayland_client::WEnum::Value(ks), .. } => {
                state.keys.push((key, u32::from(ks)));
            }
            wl_keyboard::Event::Enter { keys, .. } => {
                state.held = keys.as_chunks().0.iter().map(|key| u32::from_ne_bytes(*key)).collect();
            }
            _ => {}
        }
    }
}
impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for InjectKeyClient {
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
impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for InjectKeyClient {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Locked) {
            state.locked = true;
        }
    }
}

#[test]
fn inject_key_and_unicode_drive_shortcuts_focused_clients_and_respect_lock() -> TestResult {
    use std::os::fd::AsFd;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-inject-key";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<InjectKeyClient>();
    let qh = queue.handle();
    let mut st = InjectKeyClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let wm = st.wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();

    let surf = comp.create_surface(&qh, ());
    let xdg = wm.get_xdg_surface(&surf, &qh, ());
    let top = xdg.get_toplevel(&qh, ());
    top.set_title("InjectTarget".to_owned());
    surf.commit();
    queue.roundtrip(&mut st)?;

    let f = tempfile::NamedTempFile::new()?;
    let len = 320_i32 * 240 * 4;
    f.as_file().set_len(u64::try_from(len)?)?;
    let pool = shm.create_pool(f.as_file().as_fd(), len, &qh, ());
    let buf = pool.create_buffer(0, 320, 240, 320 * 4, wl_shm::Format::Argb8888, &qh, ());
    surf.attach(Some(&buf), 0, 0);
    surf.commit();
    queue.roundtrip(&mut st)?;

    // 1. InjectKey delivers evdev KEY_A (30) press + release directly to the focused native client.
    client.inject_key(30, true)?;
    client.inject_key(30, false)?;
    queue.roundtrip(&mut st)?;
    assert_eq!(st.keys, vec![(30, 1), (30, 0)], "focused native Wayland client must receive injected KEY_A");

    // 2. InjectUnicode delivers shifted ASCII '!' (Shift 42 + KEY_1 2) cleanly and rejects invalid scalars.
    st.keys.clear();
    client.inject_unicode(u32::from('!'))?;
    queue.roundtrip(&mut st)?;
    assert_eq!(st.keys, vec![(42, 1), (2, 1), (2, 0), (42, 0)], "inject_unicode('!') must emit Shift + 1");
    assert!(client.inject_unicode(0).is_err(), "NUL codepoint must be rejected");
    assert!(client.inject_unicode(0xD800).is_err(), "UTF-16 surrogate must be rejected");
    assert!(client.inject_key(0, true).is_err(), "evdev keycode 0 must be rejected");

    // 3. InjectKey triggers real compositor shortcuts (Super_L 125 + KEY_2 3 switches workspace to "2").
    client.inject_key(125, true)?;
    client.inject_key(3, true)?;
    client.inject_key(3, false)?;
    client.inject_key(125, false)?;
    let (_, active_ws) = client.workspaces()?;
    assert_eq!(active_ws, "2", "Super+2 via InjectKey must switch active workspace to 2");

    // 4. Atomic session lock strictly blocks BOTH InjectKey and InjectUnicode. Only a key pressed before can be let go.
    client.inject_key(30, true)?;
    let lock_mgr = st.lock_mgr.as_ref().ok_or("missing ext_session_lock_manager_v1")?.clone();
    let lock = lock_mgr.lock(&qh, ());
    queue.roundtrip(&mut st)?;
    assert!(st.locked, "session lock must engage");
    client.inject_key(30, false)?;
    assert!(client.inject_key(30, false).is_err(), "it is no longer pressed");
    assert!(client.inject_key(30, true).is_err(), "inject_key must be refused while locked");
    assert!(client.inject_unicode(u32::from('x')).is_err(), "inject_unicode must be refused while locked");
    lock.unlock_and_destroy();
    queue.roundtrip(&mut st)?;

    top.destroy();
    xdg.destroy();
    surf.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// The evdev codes of the keys that switch windows.
mod switch_keys {
    pub const ESC: u32 = 1;
    pub const TAB: u32 = 15;
    pub const F: u32 = 33;
    pub const SHIFT: u32 = 42;
    pub const ALT: u32 = 56;
    pub const F4: u32 = 62;
    pub const RIGHT: u32 = 106;
}

/// A compositor with the windows A, B and C, opened in that order.
struct SwitchRig {
    guard: CompGuard,
    client: NeoDeskComp,
    /// Follows what the compositor tells the shell.
    events: UnixStream,
    queue: EventQueue<InjectKeyClient>,
    st: InjectKeyClient,
    display: PathBuf,
    /// Where programs ask the compositor for something.
    control: PathBuf,
    /// Pixels for the windows, shared between them.
    pixels: tempfile::NamedTempFile,
    _dir: tempfile::TempDir,
}

const SWITCH_RIG_BYTES: i32 = 1280 * 800 * 4;

impl SwitchRig {
    fn new(wayland_name: &str) -> Result<Self, Box<dyn Error>> {
        use std::os::fd::AsFd;

        let dir = tempfile::tempdir()?;
        let (runtime, config_home, state_home) =
            (dir.path().join("run"), dir.path().join("config"), dir.path().join("state"));
        let (guard, control_sock, events_sock) =
            spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
        let display = runtime.join(wayland_name);
        let conn = Connection::from_socket(UnixStream::connect(&display)?)?;
        let mut queue = conn.new_event_queue::<InjectKeyClient>();
        let qh = queue.handle();
        let mut st = InjectKeyClient::default();
        let _reg = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut st)?;
        queue.roundtrip(&mut st)?;
        let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
        let wm = st.wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
        let pixels = tempfile::NamedTempFile::new()?;
        pixels.as_file().set_len(u64::try_from(SWITCH_RIG_BYTES)?)?;
        let shm = st.shm.as_ref().ok_or("missing wl_shm")?;
        let pool = shm.create_pool(pixels.as_file().as_fd(), SWITCH_RIG_BYTES, &qh, ());
        for title in ["A", "B", "C"] {
            let surf = comp.create_surface(&qh, ());
            let top = wm.get_xdg_surface(&surf, &qh, ()).get_toplevel(&qh, ());
            top.set_title(title.to_owned());
            surf.commit();
            queue.roundtrip(&mut st)?;
            surf.attach(Some(&pool.create_buffer(0, 640, 480, 640 * 4, wl_shm::Format::Argb8888, &qh, ())), 0, 0);
            surf.commit();
            queue.roundtrip(&mut st)?;
        }
        st.keys.clear();
        let events = UnixStream::connect(&events_sock)?;
        events.set_read_timeout(Some(Duration::from_secs(2)))?;
        let client = NeoDeskComp::new(&control_sock);
        Ok(Self { guard, client, events, queue, st, display, control: control_sock, pixels, _dir: dir })
    }

    /// The active window's title.
    fn active(&self) -> Result<String, Box<dyn Error>> {
        match self.client.send(&Request::ActiveWindow)? {
            Reply::ActiveWindow { window } => Ok(window.map_or_default(|w| w.title)),
            other => Err(format!("unexpected reply: {other:?}").into()),
        }
    }

    /// The title of the window picked while switching, and whether the window switcher has taken over.
    fn switching(&self) -> Result<Option<(String, bool)>, Box<dyn Error>> {
        let Some(switching) = self.client.window_switching()? else { return Ok(None) };
        let window = self.client.wire_windows()?.into_iter().find(|w| w.address == switching.address);
        Ok(Some((window.ok_or("picked a window that is not there")?.title, switching.handed_over)))
    }

    fn key(&self, key: u32, down: bool) -> TestResult {
        Ok(self.client.inject_key(key, down)?)
    }

    fn tap(&self, key: u32) -> TestResult {
        self.key(key, true)?;
        self.key(key, false)
    }

    /// `Alt` down, `keys` one after the other, `Alt` up; the active window's title after that.
    fn with_alt(&self, keys: &[u32]) -> Result<String, Box<dyn Error>> {
        self.key(switch_keys::ALT, true)?;
        keys.iter().try_for_each(|key| self.tap(*key))?;
        self.key(switch_keys::ALT, false)?;
        self.active()
    }

    /// What the windows got since the last time: evdev code and 1 for down, 0 for up.
    fn keys_of_the_windows(&mut self) -> Result<Vec<(u32, u32)>, Box<dyn Error>> {
        self.queue.roundtrip(&mut self.st)?;
        Ok(std::mem::take(&mut self.st.keys))
    }

    /// End it; the windows that the shell was told are picked, in order ("" for over).
    fn finish(mut self) -> Result<Vec<String>, Box<dyn Error>> {
        let titles: std::collections::HashMap<String, String> =
            self.client.wire_windows()?.into_iter().map(|w| (w.address, w.title)).collect();
        self.client.switch_workspace("7")?;
        let mut told = Vec::new();
        for line in BufReader::new(&self.events).lines() {
            match serde_json::from_str::<Event>(&line?)? {
                Event::WindowSwitching { address } => told.push(address.map_or_default(|a| titles[&a].clone())),
                Event::WorkspaceChanged { workspace } if workspace == "7" => break,
                _ => {}
            }
        }
        self.client.exit_session()?;
        assert!(self.guard.child.wait()?.success());
        Ok(told)
    }
}

/// The Windows key opens Start when it is let go. The app that was told of the press is told of that too (#424).
#[test]
fn no_app_thinks_that_the_windows_key_is_held_after_a_tap() -> TestResult {
    const SUPER: u32 = 125;

    let mut rig = SwitchRig::new("wayland-neodesk-super-tap")?;
    rig.tap(SUPER)?;
    assert_eq!(rig.keys_of_the_windows()?, [(SUPER, 1), (SUPER, 0)]);
    assert_eq!(rig.with_alt(&[switch_keys::TAB])?, "B");
    rig.keys_of_the_windows()?;
    assert!(rig.st.held.is_empty(), "the next window is told that these are down: {:?}", rig.st.held);
    rig.finish()?;
    Ok(())
}

/// A program that presses a key and ends, or crashes, before it lets go of it (#425).
#[test]
fn a_key_is_let_go_when_the_program_that_pressed_it_ends() -> TestResult {
    const KEY_A: u32 = 30;
    const SOCKET_VAR: &str = "NEODESK_TEST_PRESSES_A_AT";
    if let Some(socket) = std::env::var_os(SOCKET_VAR) {
        return Ok(NeoDeskComp::new(Path::new(&socket)).inject_key(KEY_A, true)?); // this is that program
    }

    let mut rig = SwitchRig::new("wayland-neodesk-key-of-ended-program")?;
    let program = Command::new(std::env::current_exe()?)
        .args(["--exact", "a_key_is_let_go_when_the_program_that_pressed_it_ends"])
        .env(SOCKET_VAR, &rig.control)
        .stdout(Stdio::null())
        .status()?;
    assert!(program.success());
    let mut got = Vec::new();
    let until = Instant::now() + Duration::from_secs(5);
    while got.len() < 2 && Instant::now() < until {
        got.extend(rig.keys_of_the_windows()?);
    }
    assert_eq!(got, [(KEY_A, 1), (KEY_A, 0)]);
    rig.finish()?;
    Ok(())
}

#[test]
fn alt_f4_closes_what_has_the_keyboard() -> TestResult {
    use switch_keys::F4;

    let mut rig = SwitchRig::new("wayland-neodesk-alt-f4")?;
    let mut overlay = DesktopOverlay::open(&rig, "neodesk-launcher")?;
    rig.with_alt(&[F4])?;
    overlay.keys()?;
    assert!(overlay.st.closed, "an overlay goes first: it has the keyboard");
    rig.queue.roundtrip(&mut rig.st)?;
    assert_eq!(rig.st.asked_to_close, 0, "the window under it stays");
    overlay.close()?;

    assert_eq!(rig.with_alt(&[F4])?, "C", "the app decides: a window with unsaved work may stay");
    rig.queue.roundtrip(&mut rig.st)?;
    assert_eq!(rig.st.asked_to_close, 1);
    rig.finish()?;
    Ok(())
}

/// An app that does not do what it is asked may be busy with a question of its own. One that does not answer hangs,
/// which the shell is told; only the user ends it (#418).
#[test]
fn an_app_that_hangs_is_reported_and_ended_only_by_the_user() -> TestResult {
    const DISPLAY_VAR: &str = "NEODESK_TEST_HANGS_AT";
    if let Some(display) = std::env::var_os(DISPLAY_VAR) {
        let conn = Connection::from_socket(UnixStream::connect(display)?)?; // this is an app that hangs
        let mut queue = conn.new_event_queue::<ProtoClient>();
        let qh = queue.handle();
        let mut app = ProtoClient::default();
        let _registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut app)?;
        queue.roundtrip(&mut app)?;
        let window = map_test_window(&mut app, &mut queue, &qh, "starts")?;
        window.toplevel.set_title("hangs".to_owned()); // from here on it reads nothing
        queue.flush()?;
        thread::sleep(Duration::from_secs(60));
        return Ok(());
    }

    let mut rig = SwitchRig::new("wayland-neodesk-not-responding")?;
    rig.events.set_read_timeout(Some(Duration::from_secs(15)))?;
    let mut events = BufReader::new(rig.events.try_clone()?).lines().map(|line| {
        serde_json::from_str::<Event>(&line.map_err(|err| err.to_string())?).map_err(|err| err.to_string())
    });
    let address_of = |title: &str| -> Result<String, Box<dyn Error>> {
        let windows = rig.client.wire_windows()?;
        Ok(windows.into_iter().find(|w| w.title == title).ok_or_else(|| format!("no window {title}"))?.address)
    };

    // It answers, and stays open however often it is asked.
    let window = address_of("C")?;
    for _ in 0..4 {
        rig.client.send(&Request::CloseWindow { address: window.clone() })?;
        rig.queue.roundtrip(&mut rig.st)?;
    }
    rig.queue.roundtrip(&mut rig.st)?;
    assert_eq!(rig.st.asked_to_close, 4);
    thread::sleep(Duration::from_secs(3)); // a report about these answered requests would now come too early

    // It does not answer, then it does.
    let asked = Instant::now();
    rig.client.send(&Request::CloseWindow { address: window.clone() })?;
    let report = events.find(|e| matches!(e, Ok(Event::WindowNotResponding { .. }) | Err(_)));
    assert!(matches!(&report, Some(Ok(Event::WindowNotResponding { window })) if window.title == "C"), "{report:?}");
    assert!(asked.elapsed() >= Duration::from_secs(4), "after {:?}", asked.elapsed());
    rig.queue.roundtrip(&mut rig.st)?;
    let report = events.find(|e| matches!(e, Ok(Event::WindowResponding { .. }) | Err(_)));
    assert!(matches!(&report, Some(Ok(Event::WindowResponding { address })) if *address == window), "{report:?}");

    let mut app = Command::new(std::env::current_exe()?)
        .args(["--exact", "an_app_that_hangs_is_reported_and_ended_only_by_the_user"])
        .env(DISPLAY_VAR, &rig.display)
        .stdout(Stdio::null())
        .spawn()?;
    let report = events.find(|e| matches!(e, Ok(Event::WindowOpened { .. }) | Err(_)));
    assert!(matches!(report, Some(Ok(_))), "{report:?}");
    // It answers until its window is complete. Asked before that, it would not count as hanging.
    let started = Instant::now();
    let hangs = loop {
        match address_of("hangs") {
            Ok(address) => break address,
            Err(err) if started.elapsed() > Duration::from_secs(15) => return Err(err),
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    };
    for _ in 0..4 {
        rig.client.send(&Request::CloseWindow { address: hangs.clone() })?;
    }
    let report = events.find(|e| matches!(e, Ok(Event::WindowNotResponding { .. }) | Err(_)));
    assert!(
        matches!(&report, Some(Ok(Event::WindowNotResponding { window })) if window.title == "hangs"),
        "{report:?}"
    );
    assert!(app.try_wait()?.is_none(), "nobody has decided to end it");
    assert_eq!(rig.client.send(&Request::EndProgram { address: hangs })?, Reply::Ok);
    assert!(!app.wait()?.success());

    // What draws the desktop is not ended with one of its windows.
    let overlay = DesktopOverlay::open(&rig, "neodesk-launcher")?;
    assert!(matches!(rig.client.send(&Request::EndProgram { address: window })?, Reply::Error { .. }));
    overlay.close()?;
    rig.finish()?;
    Ok(())
}

#[test]
fn alt_tab_switches_windows_without_the_shell() -> TestResult {
    use switch_keys::{ALT, ESC, F, SHIFT, TAB};

    let mut rig = SwitchRig::new("wayland-neodesk-alt-tab")?;
    assert_eq!(rig.active()?, "C", "the newest window is active");

    // Alt+Tab goes to the window used before; again: back.
    rig.key(ALT, true)?;
    rig.tap(TAB)?;
    assert_eq!(rig.active()?, "C", "nothing changes before Alt is let go");
    rig.key(ALT, false)?;
    assert_eq!(rig.active()?, "B", "Alt+Tab switches to the window used before");
    assert_eq!(rig.keys_of_the_windows()?, [(ALT, 1)], "neither window gets Tab, nor Alt being let go");
    assert_eq!(rig.with_alt(&[TAB])?, "C", "Alt+Tab again switches back");

    // Each further Tab goes one on, with Shift the other way round, past the ends.
    assert_eq!(rig.with_alt(&[TAB, TAB])?, "A", "from C, B, A by last use");
    rig.key(ALT, true)?;
    rig.key(SHIFT, true)?;
    rig.tap(TAB)?;
    rig.key(SHIFT, false)?;
    rig.key(ALT, false)?;
    assert_eq!(rig.active()?, "B", "from A, C, B by last use");
    assert_eq!(rig.with_alt(&[TAB, TAB, TAB])?, "B", "a full round ends where it started");

    // Esc gives up, and the app gets none of the keys that were meant for the switching.
    rig.keys_of_the_windows()?;
    assert_eq!(rig.with_alt(&[TAB, F, ESC])?, "B", "Esc stays with the window");
    assert_eq!(rig.keys_of_the_windows()?, [(ALT, 1), (ALT, 0)]);

    // An empty workspace has no active window: the window used last is the first to go to.
    rig.client.switch_workspace("5")?;
    assert_eq!(rig.with_alt(&[TAB])?, "B");

    let told = rig.finish()?;
    assert_eq!(told, ["B", "", "C", "", "B", "A", "", "B", "", "A", "C", "B", "", "A", "", "B", ""]);
    Ok(())
}

/// A part of the desktop that has the keyboard to itself, over the windows of a [`SwitchRig`].
struct DesktopOverlay {
    queue: EventQueue<OverlayFocusClient>,
    st: OverlayFocusClient,
    surf: wl_surface::WlSurface,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
}

impl DesktopOverlay {
    fn open(rig: &SwitchRig, namespace: &str) -> Result<Self, Box<dyn Error>> {
        use std::os::fd::AsFd;

        let conn = Connection::from_socket(UnixStream::connect(&rig.display)?)?;
        let mut queue = conn.new_event_queue::<OverlayFocusClient>();
        let qh = queue.handle();
        let mut st = OverlayFocusClient::default();
        let _reg = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut st)?;
        queue.roundtrip(&mut st)?;
        let surf = st.compositor.as_ref().ok_or("missing wl_compositor")?.create_surface(&qh, ());
        let shell = st.layer_shell.as_ref().ok_or("missing layer_shell")?;
        let overlay = zwlr_layer_shell_v1::Layer::Overlay;
        let layer = shell.get_layer_surface(&surf, None, overlay, namespace.to_owned(), &qh, ());
        layer.set_anchor(zwlr_layer_surface_v1::Anchor::all());
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        surf.commit();
        queue.roundtrip(&mut st)?;
        let shm = st.shm.as_ref().ok_or("missing wl_shm")?;
        let pool = shm.create_pool(rig.pixels.as_file().as_fd(), SWITCH_RIG_BYTES, &qh, ());
        surf.attach(Some(&pool.create_buffer(0, 1280, 800, 1280 * 4, wl_shm::Format::Argb8888, &qh, ())), 0, 0);
        surf.commit();
        queue.roundtrip(&mut st)?;
        assert_eq!(st.keyboard_focus, Some(surf.id()), "the overlay has the keyboard");
        st.keys.clear();
        Ok(Self { queue, st, surf, layer })
    }

    /// The keys it got since the last time, as [`SwitchRig::keys_of_the_windows`].
    fn keys(&mut self) -> Result<Vec<(u32, u32)>, Box<dyn Error>> {
        self.queue.roundtrip(&mut self.st)?;
        Ok(std::mem::take(&mut self.st.keys))
    }

    fn close(mut self) -> TestResult {
        self.layer.destroy();
        self.surf.destroy();
        self.queue.roundtrip(&mut self.st)?;
        Ok(())
    }
}

#[test]
fn alt_tab_stays_the_compositors_while_the_window_switcher_only_shows_it() -> TestResult {
    use switch_keys::{ALT, SHIFT, TAB};

    let rig = SwitchRig::new("wayland-neodesk-alt-tab-shown")?;
    rig.key(ALT, true)?;
    rig.tap(TAB)?; // C, B, A by last use: B
    let mut overlay = DesktopOverlay::open(&rig, "window-switcher")?;
    rig.tap(TAB)?;
    rig.tap(TAB)?;
    rig.key(SHIFT, true)?;
    rig.tap(TAB)?;
    rig.key(SHIFT, false)?;
    assert_eq!(rig.switching()?, Some(("A".to_owned(), false)));
    rig.key(ALT, false)?;
    assert_eq!(rig.active()?, "A", "at once, without the overlay");
    assert_eq!(overlay.keys()?, [(SHIFT, 1), (SHIFT, 0)], "no key that it could take for its own");

    // The next one does not wait for the overlay to be gone.
    assert_eq!(rig.with_alt(&[TAB])?, "C");
    overlay.close()?;
    assert_eq!(rig.active()?, "C");
    assert_eq!(rig.finish()?, ["B", "A", "C", "A", "", "C", ""]);
    Ok(())
}

#[test]
fn alt_tab_leaves_a_prompt_alone() -> TestResult {
    use switch_keys::{ALT, TAB};

    let rig = SwitchRig::new("wayland-neodesk-alt-tab-prompt")?;
    let mut prompt = DesktopOverlay::open(&rig, "neodesk-polkit")?;
    assert_eq!(rig.with_alt(&[TAB, TAB])?, "C", "no switching behind it");
    assert_eq!(prompt.keys()?, [(ALT, 1), (ALT, 0)]);
    assert_eq!(prompt.st.keyboard_focus, Some(prompt.surf.id()));
    prompt.close()?;

    // One that comes up in the middle of the switching ends it.
    rig.key(ALT, true)?;
    rig.tap(TAB)?;
    let mut prompt = DesktopOverlay::open(&rig, "neodesk-polkit")?;
    rig.key(ALT, false)?;
    assert_eq!(rig.active()?, "C");
    assert!(prompt.keys()?.is_empty(), "it was not told that Alt went down either");
    assert_eq!(prompt.st.keyboard_focus, Some(prompt.surf.id()));
    prompt.close()?;

    assert_eq!(rig.with_alt(&[TAB])?, "B", "afterwards it works as ever");
    assert_eq!(rig.finish()?, ["B", "", "B", ""]);
    Ok(())
}

#[test]
fn the_window_switcher_takes_over_from_alt_tab_with_a_key_of_its_own() -> TestResult {
    use switch_keys::{ALT, F, TAB};

    let rig = SwitchRig::new("wayland-neodesk-alt-tab-overlay")?;
    rig.key(ALT, true)?;
    rig.tap(TAB)?; // C, B, A by last use: B
    let mut overlay = DesktopOverlay::open(&rig, "window-switcher")?;
    rig.tap(F)?;
    rig.tap(TAB)?;
    assert_eq!(rig.switching()?, Some(("B".to_owned(), true)), "it goes on from the window picked so far");
    assert_eq!(rig.client.window_switching()?.ok_or("not switching")?.held, ["Alt"]);
    rig.key(ALT, false)?;
    assert_eq!(rig.active()?, "C", "the compositor chooses nothing itself");
    assert_eq!(rig.switching()?, Some(("B".to_owned(), true)), "a slow switcher can still ask");
    assert_eq!(overlay.keys()?, [(F, 1), (F, 0), (TAB, 1), (TAB, 0), (ALT, 0)], "every key, in order");
    rig.client.window_switcher_stays()?; // there is an F in it

    // Once it is closed, the next Alt+Tab is the compositor's again.
    rig.key(ALT, true)?;
    overlay.close()?;
    rig.tap(TAB)?;
    assert_eq!(rig.switching()?, Some(("B".to_owned(), false)));
    rig.key(ALT, false)?;
    assert_eq!(rig.active()?, "B");
    assert_eq!(rig.finish()?, ["B", "B", ""]);
    Ok(())
}

#[test]
fn keys_pressed_while_the_window_switcher_chooses_are_not_lost() -> TestResult {
    use switch_keys::{ALT, F, RIGHT, TAB};

    let mut rig = SwitchRig::new("wayland-neodesk-alt-tab-waiting")?;
    let a = rig.client.wire_windows()?.into_iter().find(|w| w.title == "A").ok_or("no window A")?.address;
    rig.key(ALT, true)?;
    rig.tap(TAB)?; // C, B, A by last use: B
    let mut overlay = DesktopOverlay::open(&rig, "window-switcher")?;
    rig.tap(RIGHT)?;
    rig.key(TAB, true)?;
    rig.key(ALT, false)?;
    rig.key(TAB, false)?;
    rig.keys_of_the_windows()?;
    overlay.keys()?;

    // It has yet to switch to A: a letter for A, and then Alt+Tab, twice Tab.
    rig.tap(F)?;
    assert_eq!(rig.with_alt(&[TAB, TAB])?, "C", "not before the switcher has chosen");
    assert!(overlay.keys()?.is_empty() && rig.keys_of_the_windows()?.is_empty(), "nobody gets them yet");
    assert!(matches!(rig.client.send(&Request::FocusWindow { address: a })?, Reply::Ok));
    overlay.close()?;
    let since = Instant::now();
    while rig.active()? != "B" && since.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(rig.active()?, "B", "from A, C, B by last use");
    assert_eq!(rig.keys_of_the_windows()?, [(F, 1), (F, 0), (ALT, 1)]);

    // One that does not answer gets them after a while.
    rig.key(ALT, true)?;
    rig.tap(TAB)?;
    let mut overlay = DesktopOverlay::open(&rig, "window-switcher")?;
    rig.tap(RIGHT)?;
    rig.key(ALT, false)?;
    rig.tap(F)?;
    assert_eq!(overlay.keys()?, [(RIGHT, 1), (RIGHT, 0), (ALT, 0)]);
    let since = Instant::now();
    let mut got = Vec::new();
    while got.len() < 2 && since.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(20));
        got.extend(overlay.keys()?);
    }
    assert_eq!(got, [(F, 1), (F, 0)]);
    overlay.close()?;
    rig.finish()?;
    Ok(())
}

#[test]
fn a_shift_key_let_go_after_a_waiting_letter_counts_for_it() -> TestResult {
    use switch_keys::{ALT, F, RIGHT, SHIFT, TAB};

    let mut rig = SwitchRig::new("wayland-neodesk-alt-tab-shift")?;
    let a = rig.client.wire_windows()?.into_iter().find(|w| w.title == "A").ok_or("no window A")?.address;
    rig.key(ALT, true)?;
    rig.tap(TAB)?;
    let mut overlay = DesktopOverlay::open(&rig, "window-switcher")?;
    rig.tap(RIGHT)?;
    rig.key(SHIFT, true)?;
    rig.key(ALT, false)?;
    rig.key(F, true)?;
    rig.key(SHIFT, false)?;
    rig.key(F, false)?;
    assert_eq!(overlay.keys()?, [(RIGHT, 1), (RIGHT, 0), (SHIFT, 1), (ALT, 0)]);
    rig.keys_of_the_windows()?;
    assert!(matches!(rig.client.send(&Request::FocusWindow { address: a })?, Reply::Ok));
    overlay.close()?;
    let since = Instant::now();
    let mut got = Vec::new();
    while got.len() < 3 && since.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
        got.extend(rig.keys_of_the_windows()?);
    }
    assert_eq!(got, [(F, 1), (SHIFT, 0), (F, 0)], "a capital F for the window");
    rig.finish()?;
    Ok(())
}

#[test]
fn the_window_switcher_says_whether_it_stays_open() -> TestResult {
    use switch_keys::{ALT, F, RIGHT, TAB};

    let rig = SwitchRig::new("wayland-neodesk-alt-tab-stays")?;
    rig.key(ALT, true)?;
    rig.tap(TAB)?;
    let mut overlay = DesktopOverlay::open(&rig, "window-switcher")?;
    rig.tap(F)?; // only the switcher knows whether what is typed is still there when Alt is let go
    rig.key(ALT, false)?;
    overlay.keys()?;
    rig.tap(F)?;
    assert!(overlay.keys()?.is_empty(), "it may be about to switch");
    rig.client.window_switcher_stays()?;
    let since = Instant::now();
    let mut got = Vec::new();
    while got.len() < 2 && since.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
        got.extend(overlay.keys()?);
    }
    assert_eq!(got, [(F, 1), (F, 0)]);
    rig.tap(F)?;
    assert_eq!(overlay.keys()?, [(F, 1), (F, 0)], "nothing waits any more");

    // Held and let go once more, it is asked again.
    rig.tap(ALT)?;
    overlay.keys()?;
    rig.key(RIGHT, true)?;
    assert!(overlay.keys()?.is_empty(), "it may be about to switch");
    rig.client.window_switcher_stays()?;
    rig.key(RIGHT, false)?;
    overlay.close()?;
    rig.finish()?;
    Ok(())
}

#[test]
fn shared_border_drag_resizes_and_shift_drag_rearranges_adjacent_windows() -> TestResult {
    use std::os::fd::AsFd;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-border-drag";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<SmoothScrollClient>();
    let qh = queue.handle();
    let mut st = SmoothScrollClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut st)?;
    queue.roundtrip(&mut st)?;

    let comp = st.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let shm = st.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let wm = st.wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let vptr = st.vptr_mgr.as_ref().ok_or("missing vptr_mgr")?.create_virtual_pointer(None, &qh, ());

    let map_win = |title: &str, queue: &mut EventQueue<SmoothScrollClient>, st: &mut SmoothScrollClient| {
        let surf = comp.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surf, &qh, ());
        let top = xdg.get_toplevel(&qh, ());
        top.set_title(title.to_owned());
        surf.commit();
        queue.roundtrip(st)?;
        let f = tempfile::NamedTempFile::new()?;
        let len = 400_i32 * 400 * 4;
        f.as_file().set_len(u64::try_from(len)?)?;
        let pool = shm.create_pool(f.as_file().as_fd(), len, &qh, ());
        let buf = pool.create_buffer(0, 400, 400, 400 * 4, wl_shm::Format::Argb8888, &qh, ());
        surf.attach(Some(&buf), 0, 0);
        surf.commit();
        queue.roundtrip(st)?;
        Ok::<_, Box<dyn Error>>((surf, xdg, top, f, pool, buf))
    };

    let (s1, x1, t1, _f1, _p1, _b1) = map_win("PaneLeft", &mut queue, &mut st)?;
    let (s2, x2, t2, _f2, _p2, _b2) = map_win("PaneRight", &mut queue, &mut st)?;

    let before = client.wire_windows()?;
    let left_before = before.iter().find(|w| w.title == "PaneLeft").ok_or("PaneLeft missing")?;
    let right_before = before.iter().find(|w| w.title == "PaneRight").ok_or("PaneRight missing")?;
    assert!(left_before.x < right_before.x, "PaneLeft must start on the left of PaneRight: {before:?}");
    // The shared dwindle seam sits `gaps_in + border_size` (4 px) left of PaneRight's content origin.
    let seam_x = u32::try_from(right_before.x - 4)?;

    // 1. Plain left-click-drag on the shared vertical border by +140 px resizes PaneLeft wider & PaneRight narrower.
    vptr.motion_absolute(10, seam_x, 400, 1280, 800);
    vptr.frame();
    vptr.button(11, 0x110, wl_pointer::ButtonState::Pressed);
    vptr.frame();
    vptr.motion_absolute(12, seam_x + 140, 400, 1280, 800);
    vptr.frame();
    vptr.button(13, 0x110, wl_pointer::ButtonState::Released);
    vptr.frame();
    queue.roundtrip(&mut st)?;

    let resized = client.wire_windows()?;
    let left_resized = resized.iter().find(|w| w.title == "PaneLeft").ok_or("PaneLeft after resize")?;
    let right_resized = resized.iter().find(|w| w.title == "PaneRight").ok_or("PaneRight after resize")?;
    assert!(
        right_resized.x > right_before.x + 100,
        "dragging shared border +140 px must shift PaneRight right (before={}, after={})",
        right_before.x,
        right_resized.x
    );
    assert_eq!(left_resized.x, left_before.x, "PaneLeft origin stays anchored on the left edge");

    // 2. Shift + left-click-drag across the new shared border swaps PaneLeft and PaneRight!
    let new_seam_x = u32::try_from(right_resized.x - 4)?;
    client.inject_key(42, true)?; // Left Shift down
    vptr.motion_absolute(20, new_seam_x, 400, 1280, 800);
    vptr.frame();
    vptr.button(21, 0x110, wl_pointer::ButtonState::Pressed);
    vptr.frame();
    vptr.motion_absolute(22, 1050, 400, 1280, 800);
    vptr.frame();
    vptr.button(23, 0x110, wl_pointer::ButtonState::Released);
    vptr.frame();
    queue.roundtrip(&mut st)?;
    client.inject_key(42, false)?; // Left Shift up

    let swapped = client.wire_windows()?;
    let left_after = swapped.iter().find(|w| w.title == "PaneLeft").ok_or("PaneLeft after swap")?;
    let right_after = swapped.iter().find(|w| w.title == "PaneRight").ok_or("PaneRight after swap")?;
    assert!(
        right_after.x < left_after.x,
        "Shift+drag across shared border must rearrange PaneRight left of PaneLeft: {swapped:?}"
    );

    t1.destroy();
    x1.destroy();
    s1.destroy();
    t2.destroy();
    x2.destroy();
    s2.destroy();
    vptr.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Dialogs opened one after the other don't hide each other, and none of them moves later (`#407`).
#[test]
fn dialogs_open_beside_each_other_and_stay_there() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-cascade";
    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let at = |title: &str| -> Result<(i32, i32), Box<dyn Error>> {
        let windows = client.wire_windows()?;
        let window = windows.iter().find(|w| w.title == title).ok_or_else(|| format!("no window {title}"))?;
        assert_eq!(window.floating, title != "editor");
        Ok((window.x, window.y))
    };
    let editor = map_test_window(&mut proto, &mut queue, &qh, "editor")?;
    let mut dialog = |title: &str, parent: &TestWindow| -> Result<TestWindow, Box<dyn Error>> {
        let window = map_test_window(&mut proto, &mut queue, &qh, title)?;
        window.toplevel.set_parent(Some(&parent.toplevel));
        queue.roundtrip(&mut proto)?;
        Ok(window)
    };
    let first = dialog("first", &editor)?;
    let (x, y) = at("first")?;
    let beside = |steps: i32| (x + steps * 32, y + steps * 32);
    let second = dialog("second", &editor)?;
    assert_eq!((at("first")?, at("second")?), (beside(0), beside(1)));
    let third = dialog("third", &second)?;
    assert_eq!(at("third")?, beside(2), "a dialog of a dialog goes beside that one");
    assert_eq!((at("first")?, at("second")?), (beside(0), beside(1)));

    first.toplevel.destroy();
    first.xdg_surface.destroy();
    first.surface.destroy();
    let _fourth = dialog("fourth", &editor)?;
    assert_eq!(at("fourth")?, beside(0), "the middle is free again");
    assert_eq!((at("second")?, at("third")?), (beside(1), beside(2)), "nothing moves when a dialog closes");
    drop(third);

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// A dialog stays on top of its window when that window gets another size or is moved (#411).
#[test]
fn a_dialog_stays_on_its_window_when_the_tiles_change() -> TestResult {
    use std::os::unix::fs::FileExt as _;
    const WINDOW: u8 = 0x40;
    const DIALOG: u8 = 0xc0;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-stack";
    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<SmoothScrollClient>();
    let qh = queue.handle();
    let mut app = SmoothScrollClient::default();
    let _reg = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;
    let comp = app.compositor.clone().ok_or("missing wl_compositor")?;
    let shm = app.shm.clone().ok_or("missing wl_shm")?;
    let wm = app.wm_base.clone().ok_or("missing xdg_wm_base")?;
    let vptr = app.vptr_mgr.as_ref().ok_or("missing virtual pointer")?.create_virtual_pointer(None, &qh, ());

    let paint = |surface: &wl_surface::WlSurface, (w, h): (i32, i32), shade: u8| -> TestResult {
        let file = tempfile::tempfile()?;
        file.write_all_at(&vec![shade; usize::try_from(w * h * 4)?], 0)?;
        let pool = shm.create_pool(std::os::fd::AsFd::as_fd(&file), w * h * 4, &qh, ());
        surface.attach(Some(&pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, &qh, ())), 0, 0);
        surface.commit();
        Ok(())
    };
    let open = |title: &str,
                parent: Option<&xdg_toplevel::XdgToplevel>,
                size: Option<(i32, i32)>,
                app: &mut _,
                queue: &mut EventQueue<SmoothScrollClient>| {
        let surface = comp.create_surface(&qh, ());
        let toplevel = wm.get_xdg_surface(&surface, &qh, ()).get_toplevel(&qh, ());
        toplevel.set_title(title.to_owned());
        toplevel.set_parent(parent);
        surface.commit();
        queue.roundtrip(app)?;
        let shade = if parent.is_some() { DIALOG } else { WINDOW };
        paint(&surface, size.or_else(|| app.sizes.get(&toplevel.id()).copied()).ok_or("no size")?, shade)?;
        queue.roundtrip(app)?;
        Ok::<_, Box<dyn Error>>((surface, toplevel))
    };
    let middle = |title: &str| -> Result<(u32, u32), Box<dyn Error>> {
        let windows = client.wire_windows()?;
        let w = windows.iter().find(|w| w.title == title).ok_or("no such window")?;
        Ok((u32::try_from(w.x + w.width / 2)?, u32::try_from(w.y + w.height / 2)?))
    };
    let hover = |(x, y): (u32, u32), app: &mut _, queue: &mut EventQueue<_>| -> TestResult {
        vptr.motion_absolute(1, x, y, 1280, 800);
        vptr.frame();
        queue.roundtrip(app)?;
        Ok(())
    };
    // Super and a drag; what is on the screen at the dialog's place meanwhile.
    let drag = |from, to, app: &mut _, queue: &mut EventQueue<_>| -> Result<u8, Box<dyn Error>> {
        let (x, y) = middle("question")?;
        hover(from, app, queue)?;
        client.inject_key(125, true)?;
        vptr.button(2, 0x110, wl_pointer::ButtonState::Pressed);
        hover(to, app, queue)?;
        let place = (i32::try_from(x)?, i32::try_from(y)?, 4, 4);
        let seen = screencopy_blocking(&runtime.join(wayland_name), "HEADLESS-1", Some(place), false)?;
        vptr.button(3, 0x110, wl_pointer::ButtonState::Released);
        hover(to, app, queue)?;
        client.inject_key(125, false)?;
        Ok(seen.pixels[0])
    };

    let (editor, editor_top) = open("editor", None, None, &mut app, &mut queue)?;
    let (question, question_top) = open("question", Some(&editor_top), Some((300, 200)), &mut app, &mut queue)?;
    hover(middle("question")?, &mut app, &mut queue)?;
    assert_eq!(app.pointer_focus, Some(question.id()));

    // Another window takes half of the monitor. The editor draws itself in its new size a moment later.
    let full = app.sizes[&editor_top.id()];
    open("other", None, None, &mut app, &mut queue)?;
    let half = app.sizes[&editor_top.id()];
    assert!(half.0 < full.0, "{full:?} -> {half:?}");
    paint(&editor, half, WINDOW)?;
    queue.roundtrip(&mut app)?;
    hover(middle("other")?, &mut app, &mut queue)?;
    let on_question = middle("question")?;
    hover(on_question, &mut app, &mut queue)?;
    assert_eq!(app.pointer_focus, Some(question.id()), "the dialog is behind its window");

    // The editor is dragged a little, with the pointer beside its dialog.
    let beside = (on_question.0, on_question.1 - 150);
    hover(beside, &mut app, &mut queue)?;
    assert_eq!(app.pointer_focus, Some(editor.id()));
    assert_eq!(drag(beside, (beside.0 + 3, beside.1), &mut app, &mut queue)?, DIALOG);
    hover(on_question, &mut app, &mut queue)?;
    assert_eq!(app.pointer_focus, Some(question.id()), "the dialog is behind its window after the drag");

    // A window that its dialog blocks can still be put in another place.
    app.dialogs.as_ref().ok_or("missing xdg_wm_dialog_v1")?.get_xdg_dialog(&question_top, &qh, ()).set_modal();
    let (left, right) = (middle("editor")?, middle("other")?);
    drag(beside, right, &mut app, &mut queue)?;
    assert_eq!((middle("editor")?, middle("other")?), (right, left));
    hover(middle("question")?, &mut app, &mut queue)?;
    assert_eq!(app.pointer_focus, Some(question.id()));

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Whoever goes to a window that a modal dialog blocks gets the dialog (#409).
#[test]
fn a_modal_dialog_gets_the_keyboard_of_the_window_it_blocks() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-modal";
    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);
    let conn = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;
    let _keyboard = proto.seat.as_ref().ok_or("missing wl_seat")?.get_keyboard(&qh, ());
    let modal = proto.dialogs.clone().ok_or("missing xdg_wm_dialog_v1")?;

    let editor = map_test_window(&mut proto, &mut queue, &qh, "editor")?;
    let other = map_test_window(&mut proto, &mut queue, &qh, "other")?;
    let question = map_test_window(&mut proto, &mut queue, &qh, "question")?;
    question.toplevel.set_parent(Some(&editor.toplevel));
    let hint = modal.get_xdg_dialog(&question.toplevel, &qh, ());
    queue.roundtrip(&mut proto)?;

    let go_to = |title: &str| -> TestResult {
        let window = client.windows()?.into_iter().find(|w| w.title == title).ok_or("no such window")?;
        Ok(client.focus_window(&window)?)
    };
    let blocked = || -> Result<Vec<String>, Box<dyn Error>> {
        Ok(client.windows()?.into_iter().filter(|w| w.blocked).map(|w| w.title).collect())
    };
    let active = || -> Result<Option<String>, Box<dyn Error>> { Ok(client.active_window()?.map(|w| w.title)) };

    // A dialog that is not modal leaves its window usable.
    go_to("editor")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!((active()?.as_deref(), blocked()?.len()), (Some("editor"), 0));
    assert_eq!(proto.keyboard_focus, Some(editor.surface.id()));

    // Back on the workspace where a dialog became modal meanwhile.
    client.switch_workspace("2")?;
    hint.set_modal();
    queue.roundtrip(&mut proto)?;
    client.switch_workspace("1")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!((active()?.as_deref(), blocked()?), (Some("question"), vec!["editor".to_owned()]));
    assert_eq!(proto.keyboard_focus, Some(question.surface.id()));

    // From another window to the blocked one.
    go_to("other")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.keyboard_focus, Some(other.surface.id()));
    go_to("editor")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!(active()?.as_deref(), Some("question"));
    assert_eq!(proto.keyboard_focus, Some(question.surface.id()));

    // A dialog that was minimised alone comes back, or nobody could answer it.
    let dialog = client.windows()?.into_iter().find(|w| w.title == "question").ok_or("no question")?;
    client.minimise_window(&dialog)?;
    assert!(blocked()?.is_empty(), "the switcher shows the editor, there is no dialog on the screen");
    go_to("editor")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!((active()?.as_deref(), blocked()?.len()), (Some("question"), 1));
    assert_eq!(proto.keyboard_focus, Some(question.surface.id()));

    // A question about the question.
    let sure = map_test_window(&mut proto, &mut queue, &qh, "sure")?;
    sure.toplevel.set_parent(Some(&question.toplevel));
    modal.get_xdg_dialog(&sure.toplevel, &qh, ()).set_modal();
    queue.roundtrip(&mut proto)?;
    go_to("other")?;
    go_to("editor")?;
    queue.roundtrip(&mut proto)?;
    assert_eq!((active()?.as_deref(), blocked()?), (Some("sure"), vec!["question".to_owned(), "editor".to_owned()]));

    // Answered.
    for window in [sure, question] {
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
    }
    queue.roundtrip(&mut proto)?;
    assert_eq!((active()?.as_deref(), blocked()?.len()), (Some("editor"), 0));
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.keyboard_focus, Some(editor.surface.id()));

    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn standalone_small_dialogs_float_centered_without_splitting_tiled_windows() -> TestResult {
    use std::os::fd::AsFd;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-small-dialog";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    // 1. Open a tiled main window (e.g. Terminal) on workspace 1.
    let conn1 = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut q1 = conn1.new_event_queue::<ProtoClient>();
    let qh1 = q1.handle();
    let mut p1 = ProtoClient::default();
    let _r1 = conn1.display().get_registry(&qh1, ());
    q1.roundtrip(&mut p1)?;
    let s1 = p1.compositor.as_ref().ok_or("compositor")?.create_surface(&qh1, ());
    let x1 = p1.xdg_wm_base.as_ref().ok_or("xdg_wm_base")?.get_xdg_surface(&s1, &qh1, ());
    let t1 = x1.get_toplevel(&qh1, ());
    t1.set_app_id("org.neodesk.Terminal".to_owned());
    t1.set_title("Terminal".to_owned());
    s1.commit();
    q1.roundtrip(&mut p1)?;
    let (w1, h1) = p1.last_configure_size;
    let f1 = tempfile::NamedTempFile::new()?;
    f1.as_file().set_len(u64::try_from(w1 * h1 * 4)?)?;
    let pool1 = p1.shm.as_ref().ok_or("shm")?.create_pool(f1.as_file().as_fd(), w1 * h1 * 4, &qh1, ());
    let b1 = pool1.create_buffer(0, w1, h1, w1 * 4, wl_shm::Format::Argb8888, &qh1, ());
    s1.attach(Some(&b1), 0, 0);
    s1.commit();
    q1.roundtrip(&mut p1)?;

    let before = client.wire_windows()?;
    assert_eq!(before.len(), 1);
    assert!(!before[0].floating, "main terminal must be tiled");
    let term_rect = (before[0].x, before[0].y, before[0].width, before[0].height);

    // 2. Open a standalone small fixed-size dialog (e.g. Stream Deck quit confirmation 310x185)
    // with NO set_parent and NO open main window — must float centered and NEVER split Terminal!
    let conn2 = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut q2 = conn2.new_event_queue::<ProtoClient>();
    let qh2 = q2.handle();
    let mut p2 = ProtoClient::default();
    let _r2 = conn2.display().get_registry(&qh2, ());
    q2.roundtrip(&mut p2)?;
    let s2 = p2.compositor.as_ref().ok_or("compositor")?.create_surface(&qh2, ());
    let x2 = p2.xdg_wm_base.as_ref().ok_or("xdg_wm_base")?.get_xdg_surface(&s2, &qh2, ());
    let t2 = x2.get_toplevel(&qh2, ());
    t2.set_app_id("streamdeck.exe".to_owned());
    t2.set_title("Stream Deck".to_owned());
    t2.set_min_size(310, 185);
    t2.set_max_size(310, 185);
    s2.commit();
    q2.roundtrip(&mut p2)?;
    let f2 = tempfile::NamedTempFile::new()?;
    f2.as_file().set_len(u64::try_from(310 * 185 * 4)?)?;
    let pool2 = p2.shm.as_ref().ok_or("shm")?.create_pool(f2.as_file().as_fd(), 310 * 185 * 4, &qh2, ());
    let b2 = pool2.create_buffer(0, 310, 185, 310 * 4, wl_shm::Format::Argb8888, &qh2, ());
    s2.attach(Some(&b2), 0, 0);
    s2.commit();
    q2.roundtrip(&mut p2)?;
    q1.roundtrip(&mut p1)?;

    let during = client.wire_windows()?;
    let term_during = during.iter().find(|w| w.title == "Terminal").ok_or("Terminal missing")?;
    let dlg_during = during.iter().find(|w| w.title == "Stream Deck").ok_or("Stream Deck dialog missing")?;
    assert_eq!(
        (term_during.x, term_during.y, term_during.width, term_during.height),
        term_rect,
        "opening a standalone small dialog must NEVER split or resize the tiled Terminal behind it"
    );
    assert!(dlg_during.floating, "small fixed-size dialog must float");
    assert_eq!((dlg_during.width, dlg_during.height), (310, 185));
    let expected_x = (1280 - 310) / 2;
    let expected_y = (800 - 185) / 2;
    assert!(
        (dlg_during.x - expected_x).abs() <= 4 && (dlg_during.y - expected_y).abs() <= 4,
        "small dialog must be centered over the monitor work area (got ({}, {}), expected ~({expected_x}, {expected_y}))",
        dlg_during.x,
        dlg_during.y
    );

    // 3. Closing the floating dialog leaves Terminal's geometry untouched and returns focus to it.
    t2.destroy();
    x2.destroy();
    s2.destroy();
    q2.roundtrip(&mut p2)?;
    q1.roundtrip(&mut p1)?;
    let after = client.wire_windows()?;
    assert_eq!(after.len(), 1);
    assert_eq!(
        (after[0].x, after[0].y, after[0].width, after[0].height),
        term_rect,
        "closing a floating dialog must not resize Terminal"
    );
    assert_eq!(client.active_window()?.map(|w| w.title), Some("Terminal".to_owned()));

    t1.destroy();
    x1.destroy();
    s1.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

#[test]
fn sibling_split_defers_left_tile_until_resized_buffer_commits() -> TestResult {
    use std::os::fd::AsFd;

    let tmp = tempfile::tempdir()?;
    let (runtime, config_home, state_home) =
        (tmp.path().join("run"), tmp.path().join("config"), tmp.path().join("state"));
    let wayland_name = "wayland-neodesk-size-only-defer";

    let (mut guard, control_sock, _) =
        spawn_headless_with(&runtime, &config_home, &state_home, wayland_name, "1", &["--output", "1280x800@1"])?;
    let client = NeoDeskComp::new(&control_sock);

    // 1. Map Terminal filling the full workspace (exact configure-tracking client).
    let c1 = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut q1 = c1.new_event_queue::<ProtoClient>();
    let qh1 = q1.handle();
    let mut p1 = ProtoClient::default();
    let _r1 = c1.display().get_registry(&qh1, ());
    q1.roundtrip(&mut p1)?;
    let comp1 = p1.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let wm1 = p1.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let shm1 = p1.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let s1 = comp1.create_surface(&qh1, ());
    let x1 = wm1.get_xdg_surface(&s1, &qh1, ());
    let t1 = x1.get_toplevel(&qh1, ());
    t1.set_title("LeftTerminal".to_owned());
    s1.commit();
    q1.roundtrip(&mut p1)?;
    let (w0, h0) = p1.last_configure_size;
    assert!(w0 > 1200 && h0 > 750, "expected full-workspace initial tile, got {w0}x{h0}");

    let make_buf =
        |shm: &wl_shm::WlShm,
         qh: &QueueHandle<ProtoClient>,
         w: i32,
         h: i32|
         -> Result<(tempfile::NamedTempFile, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer), Box<dyn Error>> {
            let f = tempfile::NamedTempFile::new()?;
            let len = i32::try_from(usize::try_from(w)? * usize::try_from(h)? * 4)?;
            f.as_file().set_len(u64::try_from(len)?)?;
            let pool = shm.create_pool(f.as_file().as_fd(), len, qh, ());
            let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
            Ok((f, pool, buf))
        };
    let (_f0, _pool0, b0) = make_buf(&shm1, &qh1, w0, h0)?;
    x1.set_window_geometry(0, 0, w0, h0);
    s1.attach(Some(&b0), 0, 0);
    s1.commit();
    q1.roundtrip(&mut p1)?;

    // 2. Open a full tiled sibling on the right: LeftTerminal's origin stays unchanged while its
    //    target width halves. Compositor must configure the narrower width and hold LeftTerminal's
    //    geometry/clip atomically until LeftTerminal commits the matching resized buffer (`H254`).
    let c2 = Connection::from_socket(UnixStream::connect(runtime.join(wayland_name))?)?;
    let mut q2 = c2.new_event_queue::<ProtoClient>();
    let qh2 = q2.handle();
    let mut p2 = ProtoClient::default();
    let _r2 = c2.display().get_registry(&qh2, ());
    q2.roundtrip(&mut p2)?;
    let comp2 = p2.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let wm2 = p2.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let shm2 = p2.shm.as_ref().ok_or("missing wl_shm")?.clone();
    let s2 = comp2.create_surface(&qh2, ());
    let x2 = wm2.get_xdg_surface(&s2, &qh2, ());
    let t2 = x2.get_toplevel(&qh2, ());
    t2.set_title("RightSibling".to_owned());
    s2.commit();
    q2.roundtrip(&mut p2)?;
    let (rw, rh) = p2.last_configure_size;
    let (_fr, _pr, br) = make_buf(&shm2, &qh2, rw, rh)?;
    x2.set_window_geometry(0, 0, rw, rh);
    s2.attach(Some(&br), 0, 0);
    s2.commit();
    q2.roundtrip(&mut p2)?;

    // Before LeftTerminal commits its resized buffer, its mapped size is still w0 (no premature chop).
    let mid = client.wire_windows()?;
    let left_mid = mid.iter().find(|w| w.title == "LeftTerminal").ok_or("LeftTerminal missing")?;
    assert_eq!(left_mid.width, w0, "LeftTerminal must keep full buffer size until resized commit arrives");

    // LeftTerminal receives the half-width configure, acks it, and commits the exact matching buffer.
    q1.roundtrip(&mut p1)?;
    let (w1, h1) = p1.last_configure_size;
    assert!(w1 < w0 - 500, "sibling split must configure narrower width for LeftTerminal (w0={w0}, w1={w1})");
    let (_f1, _pool1, b1) = make_buf(&shm1, &qh1, w1, h1)?;
    x1.set_window_geometry(0, 0, w1, h1);
    s1.attach(Some(&b1), 0, 0);
    s1.commit();
    q1.roundtrip(&mut p1)?;

    let after = client.wire_windows()?;
    let left_after = after.iter().find(|w| w.title == "LeftTerminal").ok_or("LeftTerminal missing after")?;
    assert_eq!(left_after.width, w1, "LeftTerminal updates atomically to exact 1:1 width on commit");
    assert_eq!(left_after.height, h1);

    t2.destroy();
    x2.destroy();
    s2.destroy();
    t1.destroy();
    x1.destroy();
    s1.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

/// Connect to the `Xwayland` that the compositor `comp` started, as an X11 app does.
fn connect_x11(comp: u32) -> Result<(RustConnection, usize), Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        for entry in std::fs::read_dir("/proc")?.flatten() {
            let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
            // The name of the program is in parentheses and can have any character; the parent is the second field after it.
            let parent =
                stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse::<u32>().ok());
            if parent != Some(comp) {
                continue;
            }
            let arguments = std::fs::read_to_string(entry.path().join("cmdline")).unwrap_or_default();
            if let Some(display) = arguments.split('\0').find(|argument| argument.starts_with(':'))
                && let Ok(connected) = RustConnection::connect(Some(display))
            {
                return Ok(connected);
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("the compositor started no Xwayland that answers".into())
}

/// `count` X11 windows on the screen, each with a picture in it.
fn open_x11_windows(x11: &RustConnection, screen: usize, count: i16) -> Result<(Vec<u32>, u32), Box<dyn Error>> {
    let screen = &x11.setup().roots[screen];
    let brush = x11.generate_id()?;
    x11.create_gc(brush, screen.root, &CreateGCAux::new().foreground(0x33_66_99))?;
    let mut windows = Vec::new();
    for place in 0..count {
        let window = x11.generate_id()?;
        let look = CreateWindowAux::new().override_redirect(1).background_pixel(screen.white_pixel);
        let class = WindowClass::INPUT_OUTPUT;
        x11.create_window(0, window, screen.root, place * 30, 40, 40, 40, 0, class, screen.root_visual, &look)?;
        x11.map_window(window)?;
        windows.push(window);
    }
    draw_x11_windows(x11, &windows, brush, 0x33_66_99)?;
    Ok((windows, brush))
}

/// Fill the windows with a color, and wait until `Xwayland` has done it.
fn draw_x11_windows(x11: &RustConnection, windows: &[u32], brush: u32, color: u32) -> Result<(), Box<dyn Error>> {
    x11.change_gc(brush, &ChangeGCAux::new().foreground(color))?;
    let everything = [X11Rectangle { x: 0, y: 0, width: 40, height: 40 }];
    for window in windows {
        x11.poly_fill_rectangle(*window, brush, &everything)?;
    }
    x11.get_input_focus()?.reply()?;
    Ok(())
}

/// The memory that a process has for itself, in KiB.
fn own_memory(process: u32) -> Result<u64, Box<dyn Error>> {
    let status = std::fs::read_to_string(format!("/proc/{process}/status"))?;
    let amount = status.lines().find_map(|line| line.strip_prefix("RssAnon:")).ok_or("no RssAnon")?;
    Ok(amount.trim().trim_end_matches("kB").trim().parse()?)
}

/// The dialogs of X11 apps block their window too, those that become modal while they are open as well (#409).
#[test]
fn a_modal_x11_dialog_gets_the_focus_of_the_window_it_blocks() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (guard, control_sock, _) = spawn_headless_in(
        &root.join("runtime"),
        &root.join("config"),
        &root.join("state"),
        "neodesk-comp-x11-modal",
        "1.0",
        &[],
        &[("NEODESK_HEADLESS_XWAYLAND", "1")],
    )?;
    let client = NeoDeskComp::new(&control_sock);
    let (x11, screen) = connect_x11(guard.child.id())?;
    let screen = &x11.setup().roots[screen];
    let atom =
        |name: &str| -> Result<u32, Box<dyn Error>> { Ok(x11.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let (net_state, modal) = (atom("_NET_WM_STATE")?, atom("_NET_WM_STATE_MODAL")?);
    let open = |title: &str, owner: Option<u32>, is_modal: bool| -> Result<u32, Box<dyn Error>> {
        let window = x11.generate_id()?;
        let look = CreateWindowAux::new().background_pixel(screen.white_pixel);
        let class = WindowClass::INPUT_OUTPUT;
        x11.create_window(0, window, screen.root, 0, 0, 300, 200, 0, class, screen.root_visual, &look)?;
        x11.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes())?;
        if let Some(owner) = owner {
            x11.change_property32(PropMode::REPLACE, window, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[owner])?;
        }
        if is_modal {
            x11.change_property32(PropMode::REPLACE, window, net_state, AtomEnum::ATOM, &[modal])?;
        }
        x11.map_window(window)?;
        x11.flush()?;
        Ok(window)
    };
    let becomes = |wanted: (&str, &[&str])| -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let windows = client.windows()?;
            let active = client.active_window()?.map_or_default(|w| w.title);
            let mut blocked: Vec<&str> = windows.iter().filter(|w| w.blocked).map(|w| w.title.as_str()).collect();
            blocked.sort_unstable();
            if (active.as_str(), blocked.as_slice()) == wanted {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!("{active} is active and {blocked:?} blocked instead of {wanted:?}").into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    let go_to = |title: &str| -> TestResult {
        let window = client.windows()?.into_iter().find(|w| w.title == title).ok_or("no such window")?;
        Ok(client.focus_window(&window)?)
    };

    let editor = open("editor", None, false)?;
    becomes(("editor", &[]))?;
    open("question", Some(editor), true)?;
    becomes(("question", &["editor"]))?;
    go_to("editor")?;
    becomes(("question", &["editor"]))?;

    let other = open("other", None, false)?;
    becomes(("other", &["editor"]))?;
    let tools = open("tools", Some(other), false)?;
    becomes(("tools", &["editor"]))?;
    go_to("other")?;
    becomes(("other", &["editor"]))?;
    let add = ClientMessageEvent::new(32, tools, net_state, [1, modal, 0, 1, 0]);
    x11.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, add)?;
    x11.flush()?;
    becomes(("other", &["editor", "other"]))?;
    go_to("other")?;
    becomes(("tools", &["editor", "other"]))?;
    let remove = ClientMessageEvent::new(32, tools, net_state, [0, modal, 0, 1, 0]);
    x11.send_event(false, screen.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, remove)?;
    x11.flush()?;
    becomes(("tools", &["editor"]))?;
    go_to("other")?;
    becomes(("other", &["editor"]))?;
    Ok(())
}

/// Every closed X11 window left its surface and its pictures behind, until the session ran out of memory (#399).
#[test]
fn x11_windows_leave_no_memory_behind_when_they_close() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (guard, _, _) = spawn_headless_in(
        &root.join("runtime"),
        &root.join("config"),
        &root.join("state"),
        "neodesk-comp-x11-close",
        "1.0",
        &[],
        &[("NEODESK_HEADLESS_XWAYLAND", "1")],
    )?;
    let (x11, screen) = connect_x11(guard.child.id())?;
    let open_and_close = |rounds: u32| -> TestResult {
        for _ in 0..rounds {
            let (windows, brush) = open_x11_windows(&x11, screen, 20)?;
            thread::sleep(Duration::from_millis(60));
            for window in windows {
                x11.destroy_window(window)?;
            }
            x11.free_gc(brush)?;
            x11.get_input_focus()?.reply()?;
        }
        thread::sleep(Duration::from_millis(500));
        Ok(())
    };

    open_and_close(20)?;
    let before = own_memory(guard.child.id())?;
    open_and_close(60)?;
    let after = own_memory(guard.child.id())?;
    assert!(after < before + 1024, "1,200 closed windows left {} KiB behind", after - before);
    Ok(())
}

/// A game or a video in an X11 window draws for hours: a picture must take no memory that stays (#399).
#[test]
fn x11_windows_take_no_more_memory_while_they_draw() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (guard, _, _) = spawn_headless_in(
        &root.join("runtime"),
        &root.join("config"),
        &root.join("state"),
        "neodesk-comp-x11-draw",
        "1.0",
        &[],
        &[("NEODESK_HEADLESS_XWAYLAND", "1")],
    )?;
    let (x11, screen) = connect_x11(guard.child.id())?;
    let (windows, brush) = open_x11_windows(&x11, screen, 40)?;
    let draw_for = |time: Duration| -> TestResult {
        let end = Instant::now() + time;
        let mut color = 0_u32;
        while Instant::now() < end {
            color = (color + 7_919) & 0xff_ff_ff;
            draw_x11_windows(&x11, &windows, brush, color)?;
            thread::sleep(Duration::from_millis(4));
        }
        Ok(())
    };

    draw_for(Duration::from_secs(3))?;
    let before = own_memory(guard.child.id())?;
    draw_for(Duration::from_secs(10))?;
    let after = own_memory(guard.child.id())?;
    assert!(after < before + 512, "10 seconds of pictures took {} KiB", after - before);
    Ok(())
}

#[derive(Default)]
struct IdleNotifyClient {
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<ExtIdleNotifierV1>,
    idled: usize,
    resumed: usize,
}

impl Dispatch<wl_registry::WlRegistry, ()> for IdleNotifyClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            if interface == wl_seat::WlSeat::interface().name {
                state.seat = Some(reg.bind::<wl_seat::WlSeat, _, _>(name, version.min(9), qh, ()));
            } else if interface == ExtIdleNotifierV1::interface().name {
                state.notifier = Some(reg.bind::<ExtIdleNotifierV1, _, _>(name, version.min(1), qh, ()));
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for IdleNotifyClient {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtIdleNotifierV1, ()> for IdleNotifyClient {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for IdleNotifyClient {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.idled += 1,
            ext_idle_notification_v1::Event::Resumed => state.resumed += 1,
            _ => {}
        }
    }
}

#[test]
fn notify_user_activity_ipc_resumes_ext_idle_notify_v1() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-idle-activity";

    let (mut guard, control_sock, _) = spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<IdleNotifyClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = IdleNotifyClient::default();
    queue.roundtrip(&mut state)?;

    let seat = state.seat.as_ref().ok_or("missing wl_seat")?.clone();
    let notifier = state.notifier.as_ref().ok_or("missing ext_idle_notifier_v1")?.clone();
    let notification = notifier.get_idle_notification(150, &seat, &qh, ());
    queue.roundtrip(&mut state)?;

    // Wait for the 150 ms idle timer to fire Idled.
    let idle_deadline = Instant::now() + Duration::from_secs(3);
    while state.idled == 0 {
        assert!(Instant::now() < idle_deadline, "ext_idle_notification_v1 never fired Idled");
        queue.roundtrip(&mut state)?;
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(state.resumed, 0);

    // Send Request::NotifyUserActivity (the path wired from org.freedesktop.ScreenSaver.SimulateUserActivity).
    assert_eq!(client.send(&Request::NotifyUserActivity)?, Reply::Ok);

    // Compositor must emit ext_idle_notification_v1::Event::Resumed to wake idle/blanking listeners.
    let resume_deadline = Instant::now() + Duration::from_secs(3);
    while state.resumed == 0 {
        assert!(Instant::now() < resume_deadline, "Request::NotifyUserActivity did not emit ext-idle-notify Resumed");
        queue.roundtrip(&mut state)?;
        thread::sleep(Duration::from_millis(20));
    }

    notification.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

impl Dispatch<ZwpIdleInhibitManagerV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &ZwpIdleInhibitManagerV1,
        _: <ZwpIdleInhibitManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpIdleInhibitorV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &ZwpIdleInhibitorV1,
        _: <ZwpIdleInhibitorV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for ProtoClient {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.idle_idled += 1,
            ext_idle_notification_v1::Event::Resumed => state.idle_resumed += 1,
            _ => {}
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)] // full Wayland zwp_idle_inhibit_manager_v1 visibility & IPC scenario
fn idle_inhibit_visibility_and_ipc_follow_surface_state() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-idle-inhibit-vis";

    let (mut guard, control_sock, events_sock) =
        spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let ev_stream = UnixStream::connect(&events_sock)?;
    ev_stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut ev_reader = BufReader::new(ev_stream);
    let wait_inhibitor_event = |reader: &mut BufReader<UnixStream>| -> TestResult {
        let mut line = String::new();
        for _ in 0..16 {
            line.clear();
            reader.read_line(&mut line)?;
            if serde_json::from_str::<Event>(line.trim())? == Event::IdleInhibitorsChanged {
                return Ok(());
            }
        }
        Err("did not receive Event::IdleInhibitorsChanged".into())
    };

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
    toplevel.set_app_id("org.example.Player".to_owned());
    toplevel.set_title("Movie.mkv".to_owned());
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let seat = proto.seat.as_ref().ok_or("missing wl_seat")?.clone();
    let notifier = proto.idle_notifier.as_ref().ok_or("missing ext_idle_notifier_v1")?.clone();
    let notification = notifier.get_idle_notification(150, &seat, &qh, ());
    let mgr = proto.idle_inhibit_mgr.as_ref().ok_or("missing zwp_idle_inhibit_manager_v1")?.clone();

    // Creating an inhibitor before attaching a buffer must NOT inhibit idle or report in IPC.
    let inhib1 = mgr.create_inhibitor(&surface, &qh, ());
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());

    // Attach a real SHM buffer so the window becomes visible on workspace "1".
    let (w, h) = (128, 96);
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(w * h * 4)?)?;
    let pool =
        proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(std::os::fd::AsFd::as_fd(&file), w * h * 4, &qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;

    let expected = vec![WireIdleInhibitor {
        app_id: "org.example.Player".to_owned(),
        title: "Movie.mkv".to_owned(),
        reason: String::new(),
    }];
    assert_eq!(client.idle_inhibitors()?, expected);
    wait_inhibitor_event(&mut ev_reader)?;

    // While visible and inhibiting, reset idle activity and verify the 150 ms timer does NOT fire Idled.
    let _ = client.send(&Request::NotifyUserActivity)?;
    queue.roundtrip(&mut proto)?;
    let idled_before = proto.idle_idled;
    thread::sleep(Duration::from_millis(320));
    queue.roundtrip(&mut proto)?;
    assert_eq!(proto.idle_idled, idled_before, "visible inhibiting surface must hold off ext-idle-notify Idled");

    // Minimizing the window hides it: IPC drops it and ext-idle-notify MUST fire Idled.
    let win = client.windows()?.into_iter().next().ok_or("expected mapped window")?;
    client.minimise_window(&win)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());
    wait_inhibitor_event(&mut ev_reader)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while proto.idle_idled == idled_before {
        assert!(Instant::now() < deadline, "minimized window still blocked ext-idle-notify Idled");
        queue.roundtrip(&mut proto)?;
        thread::sleep(Duration::from_millis(25));
    }

    // Restoring makes it visible and inhibiting again.
    client.restore_window(&win)?;
    assert_eq!(client.idle_inhibitors()?, expected);
    wait_inhibitor_event(&mut ev_reader)?;

    // Switching to another workspace hides the window: IPC drops it and Idled fires again.
    let _ = client.send(&Request::NotifyUserActivity)?;
    queue.roundtrip(&mut proto)?;
    let idled_before_ws = proto.idle_idled;
    client.switch_workspace("2")?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());
    wait_inhibitor_event(&mut ev_reader)?;
    let ws_deadline = Instant::now() + Duration::from_secs(3);
    while proto.idle_idled == idled_before_ws {
        assert!(Instant::now() < ws_deadline, "window on hidden workspace still blocked ext-idle-notify Idled");
        queue.roundtrip(&mut proto)?;
        thread::sleep(Duration::from_millis(25));
    }

    // Switching back restores visibility.
    client.switch_workspace("1")?;
    assert_eq!(client.idle_inhibitors()?, expected);
    wait_inhibitor_event(&mut ev_reader)?;

    // Hiding the window with a null-buffer commit removes its inhibitor until remapped.
    surface.attach(None, 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());
    wait_inhibitor_event(&mut ev_reader)?;

    toplevel.set_app_id("org.example.Player".to_owned());
    toplevel.set_title("Movie.mkv".to_owned());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.idle_inhibitors()?, expected);
    wait_inhibitor_event(&mut ev_reader)?;

    // Multiple inhibitors on the same surface stay active until the last one is destroyed.
    let inhib2 = mgr.create_inhibitor(&surface, &qh, ());
    queue.roundtrip(&mut proto)?;
    inhib1.destroy();
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.idle_inhibitors()?, expected, "second inhibitor on same surface must remain active");
    inhib2.destroy();
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());
    wait_inhibitor_event(&mut ev_reader)?;

    // Game Mode also appears in Request::IdleInhibitors while enabled.
    assert_eq!(client.send(&Request::SetGameMode { enabled: true })?, Reply::Ok);
    assert_eq!(
        client.idle_inhibitors()?,
        vec![WireIdleInhibitor {
            app_id: String::new(),
            title: "Game Mode".to_owned(),
            reason: "Keeping screen on".to_owned(),
        }]
    );
    assert_eq!(client.send(&Request::SetGameMode { enabled: false })?, Reply::Ok);
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());

    notification.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}

impl Dispatch<wl_subcompositor::WlSubcompositor, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_subcompositor::WlSubcompositor,
        _: wl_subcompositor::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_subsurface::WlSubsurface, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &wl_subsurface::WlSubsurface,
        _: wl_subsurface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        _: zwlr_layer_shell_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for ProtoClient {
    fn event(
        _: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)] // tests stacking-order fullscreen occlusion and synchronized layer subsurface commits
fn idle_inhibit_stacking_above_fullscreen_and_sync_subsurface_commit() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config_home = tmp.path().join("config");
    let state_home = tmp.path().join("state");
    let wayland_name = "wayland-neodesk-idle-inhibit-stack-sync";

    let (mut guard, control_sock, events_sock) =
        spawn_headless(&runtime, &config_home, &state_home, wayland_name, "1")?;
    let client = NeoDeskComp::new(&control_sock);

    let ev_stream = UnixStream::connect(&events_sock)?;
    ev_stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut ev_reader = BufReader::new(ev_stream);
    let wait_inhibitor_event = |reader: &mut BufReader<UnixStream>| -> TestResult {
        let mut line = String::new();
        for _ in 0..32 {
            line.clear();
            reader.read_line(&mut line)?;
            if serde_json::from_str::<Event>(line.trim())? == Event::IdleInhibitorsChanged {
                return Ok(());
            }
        }
        Err("did not receive Event::IdleInhibitorsChanged".into())
    };

    let stream = UnixStream::connect(runtime.join(wayland_name))?;
    let conn = Connection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<ProtoClient>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut proto = ProtoClient::default();
    queue.roundtrip(&mut proto)?;

    let comp = proto.compositor.as_ref().ok_or("missing wl_compositor")?.clone();
    let subcomp = proto.subcompositor.as_ref().ok_or("missing wl_subcompositor")?.clone();
    let xdg = proto.xdg_wm_base.as_ref().ok_or("missing xdg_wm_base")?.clone();
    let layer_shell = proto.layer_shell.as_ref().ok_or("missing zwlr_layer_shell_v1")?.clone();
    let mgr = proto.idle_inhibit_mgr.as_ref().ok_or("missing zwp_idle_inhibit_manager_v1")?.clone();

    let (w, h) = (128, 96);
    let file = tempfile::tempfile()?;
    file.set_len(u64::try_from(w * h * 4)?)?;
    let pool =
        proto.shm.as_ref().ok_or("missing wl_shm")?.create_pool(std::os::fd::AsFd::as_fd(&file), w * h * 4, &qh, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &qh, ());

    // 1. Synchronized subsurface of an already-mapped layer surface (zero managed windows present):
    //    committing the parent layer latches the child buffer and must resync inhibitors immediately.
    let layer_surf = comp.create_surface(&qh, ());
    let layer = layer_shell.get_layer_surface(
        &layer_surf,
        None,
        zwlr_layer_shell_v1::Layer::Overlay,
        "test-video-overlay".into(),
        &qh,
        (),
    );
    layer.set_size(128, 96);
    layer_surf.commit();
    queue.roundtrip(&mut proto)?;
    layer_surf.attach(Some(&buffer), 0, 0);
    layer_surf.commit();
    queue.roundtrip(&mut proto)?;

    let child_surf = comp.create_surface(&qh, ());
    let sub = subcomp.get_subsurface(&child_surf, &layer_surf, &qh, ());
    sub.set_sync();
    let sub_inhib = mgr.create_inhibitor(&child_surf, &qh, ());
    queue.roundtrip(&mut proto)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());

    // Commit buffer on synchronized child, then commit parent to latch it.
    child_surf.attach(Some(&buffer), 0, 0);
    child_surf.commit();
    queue.roundtrip(&mut proto)?;
    layer_surf.commit();
    queue.roundtrip(&mut proto)?;
    // The event comes first: a question about the list brings the list up to date by itself.
    wait_inhibitor_event(&mut ev_reader)?;
    assert_eq!(
        client.idle_inhibitors()?,
        vec![WireIdleInhibitor {
            app_id: "test-video-overlay".to_owned(),
            title: "test-video-overlay".to_owned(),
            reason: String::new(),
        }]
    );

    // Detach child buffer and latch via parent commit: inhibitor must drop immediately.
    child_surf.attach(None, 0, 0);
    child_surf.commit();
    queue.roundtrip(&mut proto)?;
    layer_surf.commit();
    queue.roundtrip(&mut proto)?;
    wait_inhibitor_event(&mut ev_reader)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());

    sub_inhib.destroy();
    sub.destroy();
    child_surf.destroy();
    layer.destroy();
    layer_surf.destroy();
    queue.roundtrip(&mut proto)?;

    // 2. Non-fullscreen inhibiting player raised ABOVE a fullscreen window stays visible and inhibits;
    //    raising the fullscreen window above the player occludes it and drops the inhibitor.
    let fs_surf = comp.create_surface(&qh, ());
    let fs_xdg = xdg.get_xdg_surface(&fs_surf, &qh, ());
    let fs_top = fs_xdg.get_toplevel(&qh, ());
    fs_top.set_app_id("org.example.Game".to_owned());
    fs_top.set_title("Fullscreen Game".to_owned());
    fs_top.set_fullscreen(None);
    fs_surf.commit();
    queue.roundtrip(&mut proto)?;
    fs_surf.attach(Some(&buffer), 0, 0);
    fs_surf.commit();
    queue.roundtrip(&mut proto)?;

    let player_surf = comp.create_surface(&qh, ());
    let player_xdg = xdg.get_xdg_surface(&player_surf, &qh, ());
    let player_top = player_xdg.get_toplevel(&qh, ());
    player_top.set_app_id("org.example.Player".to_owned());
    player_top.set_title("PiP Player".to_owned());
    player_surf.commit();
    queue.roundtrip(&mut proto)?;
    let player_inhib = mgr.create_inhibitor(&player_surf, &qh, ());
    player_surf.attach(Some(&buffer), 0, 0);
    player_surf.commit();
    queue.roundtrip(&mut proto)?;
    wait_inhibitor_event(&mut ev_reader)?;

    let wins = client.windows()?;
    let fs_win = wins.iter().find(|w| w.title == "Fullscreen Game").ok_or("missing fullscreen window")?.clone();
    let player_win = wins.iter().find(|w| w.title == "PiP Player").ok_or("missing player window")?.clone();

    let player_expected = vec![WireIdleInhibitor {
        app_id: "org.example.Player".to_owned(),
        title: "PiP Player".to_owned(),
        reason: String::new(),
    }];

    // Raise player above the fullscreen window: player is visible so its inhibitor MUST remain active.
    client.focus_window(&player_win)?;
    assert_eq!(client.idle_inhibitors()?, player_expected);

    // Raise fullscreen window above the player: player is occluded so its inhibitor MUST drop.
    client.focus_window(&fs_win)?;
    wait_inhibitor_event(&mut ev_reader)?;
    assert_eq!(client.idle_inhibitors()?, Vec::<WireIdleInhibitor>::new());

    // Raise player back above the fullscreen window: inhibitor MUST resume.
    client.focus_window(&player_win)?;
    wait_inhibitor_event(&mut ev_reader)?;
    assert_eq!(client.idle_inhibitors()?, player_expected);

    player_inhib.destroy();
    client.exit_session()?;
    assert!(guard.child.wait()?.success());
    Ok(())
}
