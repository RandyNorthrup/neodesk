// SPDX-License-Identifier: MIT
// Copyright (c) 2027 Randy Northrup

//! End-to-end integration test for `neodesk-comp`'s native X11 system tray host (`#474`).
//!
//! Spawns a private `dbus-daemon` and real `neodesk-comp --headless` (`NEODESK_HEADLESS_XWAYLAND=1`),
//! connects an X11 tray client, docks an icon via `_NET_SYSTEM_TRAY_S0` + `XEmbed`, and verifies:
//! - tray selection ownership and properties (`_NET_SYSTEM_TRAY_VISUAL`, `_NET_SYSTEM_TRAY_ORIENTATION`);
//! - reparenting, `XEMBED_EMBEDDED_NOTIFY`, and zero floating windows in `neodesk-comp` IPC;
//! - `StatusNotifierItem` registration, `Title`/`Status`/`IconPixmap` exact pixels, and `DamageNotify` repaint updates;
//! - `Activate` (button 1) and `ContextMenu` (button 3) D-Bus calls delivered as X11 button events;
//! - automatic re-registration when `org.kde.StatusNotifierWatcher` restarts;
//! - clean D-Bus unregistration when the X11 icon window is destroyed.

use std::collections::HashMap;
use std::error::Error;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};
use wayland_client::protocol::{wl_compositor, wl_output, wl_registry, wl_surface};
use wayland_client::{Connection as WlConnection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event as X11Event;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeGCAux, ClientMessageEvent, ClipOrdering, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, PropMode, Rectangle as X11Rect, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};
use zbus::{Connection, OwnedVariant, Variant};

type TestResult = Result<(), Box<dyn Error>>;

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const SYSTEM_TRAY_REQUEST_DOCK: u32 = 0;
const XEMBED_EMBEDDED_NOTIFY: u32 = 0;

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_private_dbus(runtime_dir: &Path) -> Result<(ChildGuard, String), Box<dyn Error>> {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("dbus-daemon stdout missing")?;
    let mut addr = String::new();
    BufReader::new(stdout).read_line(&mut addr)?;
    let addr = addr.trim().to_owned();
    if addr.is_empty() {
        return Err("dbus-daemon printed empty address".into());
    }
    Ok((ChildGuard(child), addr))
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

fn connect_x11(comp_pid: u32) -> Result<(RustConnection, usize), Box<dyn Error>> {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        for entry in std::fs::read_dir("/proc")?.flatten() {
            let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
            let parent =
                stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse::<u32>().ok());
            if parent != Some(comp_pid) {
                continue;
            }
            let cmdline = std::fs::read_to_string(entry.path().join("cmdline")).unwrap_or_default();
            if let Some(display) = cmdline.split('\0').find(|arg| arg.starts_with(':'))
                && let Ok(conn) = RustConnection::connect(Some(display))
            {
                return Ok(conn);
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("neodesk-comp did not start an Xwayland server".into())
}

mod mock_watcher {
    #![allow(missing_docs, clippy::unused_self, clippy::used_underscore_binding)]

    use std::sync::mpsc::Sender;

    pub struct Watcher {
        pub registered: Sender<String>,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        fn register_status_notifier_item(&self, service: String) {
            let _ = self.registered.send(service);
        }

        fn register_status_notifier_host(&self, _service: String) {}

        #[zbus(property)]
        fn registered_status_notifier_items(&self) -> Vec<String> {
            Vec::new()
        }

        #[zbus(property)]
        fn is_status_notifier_host_registered(&self) -> bool {
            true
        }

        #[zbus(property)]
        fn protocol_version(&self) -> i32 {
            0
        }
    }
}

async fn connect_bus(addr: &str) -> Result<Connection, Box<dyn Error>> {
    let address = zbus::Address::try_from(addr)?;
    Ok(zbus::connection::Builder::address(address).build().await?)
}

async fn start_watcher(addr: &str, tx: mpsc::Sender<String>) -> Result<Connection, Box<dyn Error>> {
    let address = zbus::Address::try_from(addr)?;
    Ok(zbus::connection::Builder::address(address)
        .serve_at(WATCHER_PATH, mock_watcher::Watcher { registered: tx })
        .name(WATCHER_NAME)
        .build()
        .await?)
}

async fn fetch_sni_props(
    conn: &Connection,
    sni_name: &str,
) -> Result<(String, String, Vec<(i32, i32, Vec<u8>)>), Box<dyn Error>> {
    let reply = conn
        .call_method(Some(sni_name), ITEM_PATH, Some("org.freedesktop.DBus.Properties"), "GetAll", &(ITEM_IFACE,))
        .await?;
    let (props,): (HashMap<String, OwnedVariant>,) = reply.body().deserialize()?;
    let title = match props.get("Title").map(|v| &**v) {
        Some(Variant::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    let status = match props.get("Status").map(|v| &**v) {
        Some(Variant::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    let mut pixmaps = Vec::new();
    if let Some(Variant::Array(arr)) = props.get("IconPixmap").map(|v| &**v) {
        for entry in arr.iter() {
            if let Variant::Structure(st) = entry {
                let fields = st.fields();
                if let (Some(Variant::I32(w)), Some(Variant::I32(h)), Some(Variant::Array(bytes))) =
                    (fields.first(), fields.get(1), fields.get(2))
                {
                    let raw: Vec<u8> =
                        bytes.iter().filter_map(|v| if let Variant::U8(b) = v { Some(*b) } else { None }).collect();
                    pixmaps.push((*w, *h, raw));
                }
            }
        }
    }
    Ok((title, status, pixmaps))
}

fn has_rgb_pixels(pixmaps: &[(i32, i32, Vec<u8>)], min_r: u8, max_r: u8, min_g: u8, min_b: u8) -> bool {
    pixmaps.iter().any(|(_, _, data)| {
        data.as_chunks::<4>()
            .0
            .iter()
            .filter(|&&[a, r, g, b]| a > 200 && r >= min_r && r <= max_r && g >= min_g && b >= min_b)
            .count()
            >= 64
    })
}

fn paint_solid(x11: &RustConnection, win: u32, gc: u32, rgb: u32) -> TestResult {
    x11.change_gc(gc, &ChangeGCAux::new().foreground(rgb))?;
    x11.poly_fill_rectangle(win, gc, &[X11Rect { x: 0, y: 0, width: 64, height: 64 }])?;
    x11.flush()?;
    Ok(())
}

#[derive(Default)]
struct TopBarClient {
    compositor: Option<wl_compositor::WlCompositor>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    output: Option<wl_output::WlOutput>,
    configured: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for TopBarClient {
    fn event(
        state: &mut Self,
        reg: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &WlConnection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(reg.bind(name, version.min(4), qh, ())),
                "zwlr_layer_shell_v1" => state.layer_shell = Some(reg.bind(name, version.min(4), qh, ())),
                "wl_output" if state.output.is_none() => state.output = Some(reg.bind(name, version.min(3), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for TopBarClient {
    fn event(
        state: &mut Self,
        surface: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

delegate_noop!(TopBarClient: ignore wl_compositor::WlCompositor);
delegate_noop!(TopBarClient: ignore wl_surface::WlSurface);
delegate_noop!(TopBarClient: ignore wl_output::WlOutput);
delegate_noop!(TopBarClient: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);

struct TopBarGuard {
    _conn: WlConnection,
    _surface: wl_surface::WlSurface,
    _layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
}

fn reserve_top_bar(socket_path: &Path, height: u32) -> Result<TopBarGuard, Box<dyn Error>> {
    let stream = UnixStream::connect(socket_path)?;
    let conn = WlConnection::from_socket(stream)?;
    let mut queue = conn.new_event_queue::<TopBarClient>();
    let qh = queue.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut state = TopBarClient::default();
    queue.roundtrip(&mut state)?;
    let comp = state.compositor.clone().ok_or("missing wl_compositor")?;
    let shell = state.layer_shell.clone().ok_or("missing zwlr_layer_shell_v1")?;
    let surface = comp.create_surface(&qh, ());
    let layer = shell.get_layer_surface(
        &surface,
        state.output.as_ref(),
        zwlr_layer_shell_v1::Layer::Top,
        "neodesk-bar".to_owned(),
        &qh,
        (),
    );
    layer.set_anchor(
        zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left | zwlr_layer_surface_v1::Anchor::Right,
    );
    layer.set_size(0, height);
    layer.set_exclusive_zone(i32::try_from(height)?);
    surface.commit();
    queue.roundtrip(&mut state)?;
    assert!(state.configured, "top bar layer surface was not configured");
    Ok(TopBarGuard { _conn: conn, _surface: surface, _layer: layer })
}

#[test]
#[allow(clippy::too_many_lines)] // full end-to-end X11 -> XEmbed -> SNI -> click -> restart -> cleanup scenario
fn x11_tray_docks_publishes_clicks_repaints_reregisters_and_cleans_up() -> TestResult {
    let tmp = tempfile::tempdir()?;
    let rt = tmp.path().join("run");
    let cfg = tmp.path().join("config");
    let st = tmp.path().join("state");
    std::fs::create_dir_all(&rt)?;
    std::fs::create_dir_all(&cfg)?;
    std::fs::create_dir_all(&st)?;

    let (_dbus_guard, dbus_addr) = spawn_private_dbus(&rt)?;
    let (reg_tx, reg_rx) = mpsc::channel::<String>();
    let watcher = zbus::block_on(start_watcher(&dbus_addr, reg_tx))?;
    let probe_bus = zbus::block_on(connect_bus(&dbus_addr))?;

    let ipc_sock = rt.join("neodesk-comp.sock");
    let ev_sock = rt.join("neodesk-comp-events.sock");
    let comp = Command::new(env!("CARGO_BIN_EXE_neodesk-comp"))
        .args(["--headless", "--width", "1280", "--height", "800", "--socket", "wayland-x11-tray-test"])
        .arg("--ipc-socket")
        .arg(&ipc_sock)
        .arg("--events-socket")
        .arg(&ev_sock)
        .env("XDG_RUNTIME_DIR", &rt)
        .env("XDG_CONFIG_HOME", &cfg)
        .env("XDG_STATE_HOME", &st)
        .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
        .env("NEODESK_HEADLESS_XWAYLAND", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let comp_pid = comp.id();
    let _comp_guard = ChildGuard(comp);

    assert!(wait_for_socket(&ipc_sock, Duration::from_secs(15)), "neodesk-comp IPC socket never came up");
    // Reserve a 32 px top bar exclusive zone so tray click coordinates must clamp into the usable area (y >= 32).
    let _bar_guard = reserve_top_bar(&rt.join("wayland-x11-tray-test"), 32)?;
    let (x11, screen_num) = connect_x11(comp_pid)?;
    let root = x11.setup().roots[screen_num].root;
    let root_depth = x11.setup().roots[screen_num].root_depth;
    let root_visual = x11.setup().roots[screen_num].root_visual;

    let sel_atom = x11.intern_atom(false, format!("_NET_SYSTEM_TRAY_S{screen_num}").as_bytes())?.reply()?.atom;
    let opcode_atom = x11.intern_atom(false, b"_NET_SYSTEM_TRAY_OPCODE")?.reply()?.atom;
    let orient_atom = x11.intern_atom(false, b"_NET_SYSTEM_TRAY_ORIENTATION")?.reply()?.atom;
    let visual_atom = x11.intern_atom(false, b"_NET_SYSTEM_TRAY_VISUAL")?.reply()?.atom;
    let xembed_atom = x11.intern_atom(false, b"_XEMBED")?.reply()?.atom;
    let xembed_info_atom = x11.intern_atom(false, b"_XEMBED_INFO")?.reply()?.atom;
    let net_wm_name = x11.intern_atom(false, b"_NET_WM_NAME")?.reply()?.atom;
    let utf8_string = x11.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;

    // 1) Wait for _NET_SYSTEM_TRAY_S0 owner to appear.
    let deadline = Instant::now() + Duration::from_secs(10);
    let tray_owner = loop {
        let owner = x11.get_selection_owner(sel_atom)?.reply()?.owner;
        if owner != NONE {
            break owner;
        }
        assert!(Instant::now() < deadline, "_NET_SYSTEM_TRAY_S0 has no owner");
        thread::sleep(Duration::from_millis(50));
    };
    let orient = x11.get_property(false, tray_owner, orient_atom, AtomEnum::CARDINAL, 0, 1)?.reply()?;
    assert_eq!(orient.value32().and_then(|mut v| v.next()), Some(0));
    let visual = x11.get_property(false, tray_owner, visual_atom, AtomEnum::VISUALID, 0, 1)?.reply()?;
    assert!(visual.value32().and_then(|mut v| v.next()).is_some_and(|v| v != 0));

    // 2) Create an X11 icon window and dock it with SYSTEM_TRAY_REQUEST_DOCK.
    let icon_win = x11.generate_id()?;
    let gc = x11.generate_id()?;
    x11.create_window(
        root_depth,
        icon_win,
        root,
        0,
        0,
        24,
        24,
        0,
        WindowClass::INPUT_OUTPUT,
        root_visual,
        &CreateWindowAux::new().background_pixel(0x00_20_e0_ff).event_mask(
            EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::STRUCTURE_NOTIFY,
        ),
    )?;
    x11.create_gc(gc, icon_win, &CreateGCAux::new().foreground(0x00_20_e0_ff))?;
    x11.change_property8(PropMode::REPLACE, icon_win, net_wm_name, utf8_string, b"Classic Tray App")?;
    x11.change_property8(PropMode::REPLACE, icon_win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"classic\0Classic\0")?;
    x11.change_property32(PropMode::REPLACE, icon_win, xembed_info_atom, xembed_info_atom, &[0, 1])?;
    // Apply a hollow non-rectangular XShape bounding region (two feet with a center gap and
    // transparent top/bottom margins, like Wine's shaped tray icons) so clicks on unshaped edges
    // or the empty center column would fall through instead of hitting the window.
    x11.shape_rectangles(
        shape::SO::SET,
        shape::SK::BOUNDING,
        ClipOrdering::UNSORTED,
        icon_win,
        0,
        0,
        &[
            X11Rect { x: 3, y: 4, width: 18, height: 10 },
            X11Rect { x: 3, y: 14, width: 4, height: 4 },
            X11Rect { x: 17, y: 14, width: 4, height: 4 },
        ],
    )?;

    let dock_msg =
        ClientMessageEvent::new(32, tray_owner, opcode_atom, [CURRENT_TIME, SYSTEM_TRAY_REQUEST_DOCK, icon_win, 0, 0]);
    x11.send_event(false, tray_owner, EventMask::NO_EVENT, dock_msg)?;
    x11.flush()?;

    // 3) Verify XEmbed reparent + embedded notify, and paint cyan when exposed.
    let mut got_embedded = false;
    let mut got_reparent = false;
    let embed_deadline = Instant::now() + Duration::from_secs(10);
    while (!got_embedded || !got_reparent) && Instant::now() < embed_deadline {
        if let Some(ev) = x11.poll_for_event()? {
            match ev {
                X11Event::ClientMessage(m)
                    if m.window == icon_win
                        && m.type_ == xembed_atom
                        && m.data.as_data32()[1] == XEMBED_EMBEDDED_NOTIFY =>
                {
                    got_embedded = true;
                }
                X11Event::ReparentNotify(r) if r.window == icon_win && r.parent != root => {
                    got_reparent = true;
                }
                X11Event::Expose(e) if e.window == icon_win => {
                    paint_solid(&x11, icon_win, gc, 0x00_20_e0_ff)?;
                }
                _ => {}
            }
        } else {
            thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(got_embedded, "client did not receive XEMBED_EMBEDDED_NOTIFY");
    assert!(got_reparent, "client icon window was not reparented into tray container");
    paint_solid(&x11, icon_win, gc, 0x00_20_e0_ff)?;

    // 4) Verify StatusNotifierItem registration and exact cyan pixels.
    let sni_name = reg_rx.recv_timeout(Duration::from_secs(10))?;
    let pix_deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_cyan = false;
    while Instant::now() < pix_deadline {
        let (title, status, pixmaps) = zbus::block_on(fetch_sni_props(&probe_bus, &sni_name))?;
        if title == "Classic Tray App" && status == "Active" && has_rgb_pixels(&pixmaps, 0, 60, 200, 220) {
            saw_cyan = true;
            break;
        }
        paint_solid(&x11, icon_win, gc, 0x00_20_e0_ff)?;
        thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_cyan, "StatusNotifierItem did not publish expected title/status/cyan IconPixmap");

    // 5) Verify neodesk-comp shows 0 floating desktop windows for the tray container/icon.
    let ipc = NeoDeskComp::new(&ipc_sock);
    let reply = ipc.send(&Request::Windows)?;
    let Reply::Windows { windows } = reply else {
        return Err(format!("unexpected IPC reply: {reply:?}").into());
    };
    assert!(windows.is_empty(), "tray container or icon leaked onto desktop windows: {windows:?}");

    // 6) Call Activate (button 1) and ContextMenu (button 3) with y=14 inside the 32 px top bar and verify
    //    X11 button events arrive inside the usable work area (root_y >= 32, never covered by the bar).
    zbus::block_on(async {
        probe_bus
            .call_method(Some(sni_name.as_str()), ITEM_PATH, Some(ITEM_IFACE), "Activate", &(400_i32, 14_i32))
            .await?;
        probe_bus
            .call_method(Some(sni_name.as_str()), ITEM_PATH, Some(ITEM_IFACE), "ContextMenu", &(400_i32, 14_i32))
            .await?;
        Ok::<(), zbus::Error>(())
    })?;
    let mut pressed = Vec::new();
    let mut released = Vec::new();
    let mut press_root_ys = Vec::new();
    let click_deadline = Instant::now() + Duration::from_secs(10);
    while (!pressed.contains(&1) || !pressed.contains(&3) || !released.contains(&1) || !released.contains(&3))
        && Instant::now() < click_deadline
    {
        if let Some(ev) = x11.poll_for_event()? {
            match ev {
                X11Event::ButtonPress(b) if b.event == icon_win => {
                    pressed.push(b.detail);
                    press_root_ys.push(b.root_y);
                }
                X11Event::ButtonRelease(b) if b.event == icon_win => released.push(b.detail),
                _ => {}
            }
        } else {
            thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(pressed.contains(&1) && released.contains(&1), "left click not delivered: {pressed:?}/{released:?}");
    assert!(pressed.contains(&3) && released.contains(&3), "right click not delivered: {pressed:?}/{released:?}");
    assert!(
        press_root_ys.iter().all(|&y| y == 32),
        "clicks inside 32 px top bar must land on first usable row (y=32), got {press_root_ys:?}"
    );

    // 7) Repaint icon bright yellow and verify DamageNotify updates IconPixmap on D-Bus.
    paint_solid(&x11, icon_win, gc, 0x00_ff_ee_10)?;
    let repaint_deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_yellow = false;
    while Instant::now() < repaint_deadline {
        let (_, _, pixmaps) = zbus::block_on(fetch_sni_props(&probe_bus, &sni_name))?;
        if has_rgb_pixels(&pixmaps, 220, 255, 200, 0) {
            saw_yellow = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(saw_yellow, "IconPixmap did not update after X11 repaint");

    // 8) Restart the mock StatusNotifierWatcher and verify automatic re-registration.
    drop(watcher);
    thread::sleep(Duration::from_millis(150));
    let (reg2_tx, reg2_rx) = mpsc::channel::<String>();
    let _watcher2 = zbus::block_on(start_watcher(&dbus_addr, reg2_tx))?;
    let reregistered = reg2_rx.recv_timeout(Duration::from_secs(10))?;
    assert_eq!(reregistered, sni_name, "active X11 icon was not re-registered after watcher restart");

    // 9) Destroy the X11 icon window and verify its SNI bus name vanishes cleanly.
    x11.destroy_window(icon_win)?;
    x11.flush()?;
    let gone_deadline = Instant::now() + Duration::from_secs(10);
    let mut vanished = false;
    while Instant::now() < gone_deadline {
        let has_owner: bool = zbus::block_on(async {
            let reply = probe_bus
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "NameHasOwner",
                    &(sni_name.as_str(),),
                )
                .await?;
            reply.body().deserialize()
        })?;
        if !has_owner {
            vanished = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(vanished, "StatusNotifierItem bus name remained after X11 icon window was destroyed");

    // 10) Dock a second icon, take over _NET_SYSTEM_TRAY_S0 (SelectionClear), and verify the surviving
    //     client icon is reparented back to the root window rather than destroyed with its container.
    let icon2 = x11.generate_id()?;
    x11.create_window(
        root_depth,
        icon2,
        root,
        0,
        0,
        24,
        24,
        0,
        WindowClass::INPUT_OUTPUT,
        root_visual,
        &CreateWindowAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
    )?;
    x11.change_property32(PropMode::REPLACE, icon2, xembed_info_atom, xembed_info_atom, &[0, 1])?;
    let dock2 =
        ClientMessageEvent::new(32, tray_owner, opcode_atom, [CURRENT_TIME, SYSTEM_TRAY_REQUEST_DOCK, icon2, 0, 0]);
    x11.send_event(false, tray_owner, EventMask::NO_EVENT, dock2)?;
    x11.flush()?;
    let _sni2 = reg2_rx.recv_timeout(Duration::from_secs(10))?;

    let rival = x11.generate_id()?;
    x11.create_window(
        root_depth,
        rival,
        root,
        -1,
        -1,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        root_visual,
        &CreateWindowAux::new().override_redirect(1),
    )?;
    x11.set_selection_owner(rival, sel_atom, CURRENT_TIME)?;
    x11.flush()?;

    let mut reparented_to_root = false;
    let clear_deadline = Instant::now() + Duration::from_secs(10);
    while !reparented_to_root && Instant::now() < clear_deadline {
        if let Some(ev) = x11.poll_for_event()? {
            if let X11Event::ReparentNotify(r) = ev
                && r.window == icon2
                && r.parent == root
            {
                reparented_to_root = true;
            }
        } else {
            thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(reparented_to_root, "surviving icon was not reparented back to root on SelectionClear");
    assert!(
        x11.get_geometry(icon2)?.reply().is_ok(),
        "surviving icon window was destroyed along with tray container on SelectionClear"
    );
    Ok(())
}
