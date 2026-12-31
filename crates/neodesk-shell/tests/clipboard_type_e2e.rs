// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Real end-to-end Wayland integration test for `TASK-CLIPBOARD-TYPE` (`Super+Ctrl+V`).
//!
//! Spawns a real headless `neodesk-comp`, a real isolated D-Bus session daemon, a real
//! `neodesk-shell` warm host, a real focused GTK 4 `TextView` window, and real `wl-copy`/`wl-paste`
//! clients to prove all three acceptance criteria without mocks:
//! - `AC-CLIPTYPE-1`: Multi-line ASCII + symbols + tabs + Unicode (`"Hello, Café! €100\nLine 2\tOK"`)
//!   is typed verbatim into the focused window via `zwp_virtual_keyboard_v1`, and the Wayland
//!   clipboard contents remain completely untouched.
//! - `AC-CLIPTYPE-2`: Empty clipboard and non-text (`image/png`) clipboard emit zero keystrokes and
//!   deliver real desktop notifications via `org.freedesktop.Notifications`.
//! - `AC-CLIPTYPE-3`: Refuses typing while the session is locked (`ext-session-lock-v1`), aborts
//!   mid-stream on `neodesk clipboard stop`, and aborts automatically when window focus changes.

use std::error::Error;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, Request};
use neodesk_core::ipc::{self, Request as ShellRequest};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::{self, ExtSessionLockV1},
};

type TestResult = Result<(), Box<dyn Error>>;

/// Minimal valid 1×1 PNG payload used for `AC-CLIPTYPE-2` non-text clipboard testing.
const PNG_1X1: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R', 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, b'I',
    b'D', b'A', b'T', 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0,
    0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
];

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn find_workspace_binaries() -> Option<(PathBuf, PathBuf, PathBuf)> {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR")?);
    let root = manifest_dir.parent()?.parent()?;
    for profile in ["release", "debug"] {
        let dir = root.join("target").join(profile);
        let comp = dir.join("neodesk-comp");
        let shell = dir.join("neodesk-shell");
        let cli = dir.join("neodesk");
        if comp.is_file() && shell.is_file() && cli.is_file() {
            return Some((comp, shell, cli));
        }
    }
    None
}

fn wait_for_socket(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() && UnixStream::connect(path).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

fn wait_until<F: Fn() -> bool>(timeout: Duration, check: F) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    check()
}

fn spawn_dbus_session() -> Result<(ChildGuard, String), Box<dyn Error>> {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--nopidfile", "--print-address=1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("dbus-daemon stdout missing")?;
    let mut reader = BufReader::new(stdout);
    let mut addr = String::new();
    reader.read_line(&mut addr)?;
    let addr = addr.trim().to_owned();
    if addr.is_empty() {
        let _ = child.kill();
        return Err("dbus-daemon returned empty address".into());
    }
    Ok((ChildGuard(child), addr))
}

fn run_target_window() -> TestResult {
    let out_path = PathBuf::from(std::env::var("NEODESK_CLIP_E2E_OUT")?);
    let clear_path = PathBuf::from(std::env::var("NEODESK_CLIP_E2E_CLEAR")?);
    let ready_path = PathBuf::from(std::env::var("NEODESK_CLIP_E2E_READY")?);

    gtk::init()?;
    let app = gtk::Application::new(Some("org.neodesk.ClipTypeTarget"), gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| {
        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .title("ClipTypeTarget")
            .default_width(480)
            .default_height(240)
            .build();
        let view = gtk::TextView::new();
        view.set_editable(true);
        view.set_cursor_visible(true);
        win.set_child(Some(&view));

        let buf = view.buffer();
        let out_write = out_path.clone();
        buf.connect_changed(move |b| {
            let text = b.text(&b.start_iter(), &b.end_iter(), true);
            let _ = fs::write(&out_write, text.as_bytes());
        });

        let clear_buf = buf.clone();
        let out_clear = out_path.clone();
        let clear_flag = clear_path.clone();
        glib::timeout_add_local(Duration::from_millis(20), move || {
            if clear_flag.exists() {
                clear_buf.set_text("");
                let _ = fs::write(&out_clear, b"");
                let _ = fs::remove_file(&clear_flag);
            }
            glib::ControlFlow::Continue
        });

        let ready_flag = ready_path.clone();
        win.connect_map(move |_| {
            let _ = fs::write(&ready_flag, b"ready");
        });

        win.present();
        view.grab_focus();
    });
    let _ = app.run_with_args::<&str>(&[]);
    Ok(())
}

fn run_distractor_window() -> TestResult {
    let ready_path = PathBuf::from(std::env::var("NEODESK_CLIP_E2E_READY")?);
    gtk::init()?;
    let app = gtk::Application::new(Some("org.neodesk.ClipTypeDistractor"), gio::ApplicationFlags::NON_UNIQUE);
    app.connect_activate(move |app| {
        let win = gtk::ApplicationWindow::builder()
            .application(app)
            .title("ClipTypeDistractor")
            .default_width(300)
            .default_height(200)
            .build();
        let label = gtk::Label::new(Some("Distractor"));
        win.set_child(Some(&label));
        let ready_flag = ready_path.clone();
        win.connect_map(move |_| {
            let _ = fs::write(&ready_flag, b"ready");
        });
        win.present();
    });
    let _ = app.run_with_args::<&str>(&[]);
    Ok(())
}

#[derive(Default)]
struct LockState {
    manager: Option<ExtSessionLockManagerV1>,
    locked: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for LockState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event
            && interface == "ext_session_lock_manager_v1"
        {
            state.manager = Some(registry.bind(name, 1, qh, ()));
        }
    }
}

impl Dispatch<ExtSessionLockManagerV1, ()> for LockState {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockManagerV1,
        _: <ExtSessionLockManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockState {
    fn event(
        state: &mut Self,
        _: &ExtSessionLockV1,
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

fn run_session_locker() -> TestResult {
    let ready_path = PathBuf::from(std::env::var("NEODESK_CLIP_E2E_READY")?);
    let unlock_path = PathBuf::from(std::env::var("NEODESK_CLIP_E2E_UNLOCK")?);
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue::<LockState>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut state = LockState::default();
    queue.roundtrip(&mut state)?;
    let mgr = state.manager.clone().ok_or("no ext_session_lock_manager_v1")?;
    let lock = mgr.lock(&qh, ());
    queue.roundtrip(&mut state)?;
    if state.locked {
        fs::write(&ready_path, b"locked")?;
    }
    while !unlock_path.exists() {
        thread::sleep(Duration::from_millis(20));
    }
    lock.unlock_and_destroy();
    let _ = queue.roundtrip(&mut state);
    Ok(())
}

fn spawn_wl_copy(runtime: &Path, wayland: &str, mime: &str, bytes: &[u8]) -> Result<ChildGuard, Box<dyn Error>> {
    let mut child = Command::new("wl-copy")
        .args(["--foreground", "--type", mime])
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", wayland)
        .env_remove("DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(bytes)?;
    }
    thread::sleep(Duration::from_millis(80));
    Ok(ChildGuard(child))
}

fn clear_wl_clipboard(runtime: &Path, wayland: &str) -> TestResult {
    let status = Command::new("wl-copy")
        .arg("--clear")
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", wayland)
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    assert!(status.success(), "wl-copy --clear failed");
    thread::sleep(Duration::from_millis(60));
    Ok(())
}

fn read_wl_paste(runtime: &Path, wayland: &str) -> Result<String, Box<dyn Error>> {
    let out = Command::new("wl-paste")
        .arg("--no-newline")
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", wayland)
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    assert!(out.status.success(), "wl-paste failed");
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn shell_call(warm_sock: &Path, req: &ShellRequest) -> Result<serde_json::Value, Box<dyn Error>> {
    ipc::call(warm_sock, req, Duration::from_secs(5))
        .map_err(|err| -> Box<dyn Error> { format!("shell ipc failed: {err}").into() })
}

fn notification_total(warm_sock: &Path) -> usize {
    let Ok(val) = shell_call(warm_sock, &ShellRequest::new("notifications").with("action", "state")) else {
        return 0;
    };
    let active = val.get("active").and_then(serde_json::Value::as_array).map_or(0, Vec::len);
    let history = val.get("history").and_then(serde_json::Value::as_array).map_or(0, Vec::len);
    active + history
}

fn clear_target_buffer(clear_path: &Path, out_path: &Path) -> TestResult {
    fs::write(clear_path, b"1")?;
    assert!(wait_until(Duration::from_secs(2), || !clear_path.exists()), "target buffer clear timed out");
    assert_eq!(fs::read_to_string(out_path).unwrap_or_default(), "");
    Ok(())
}

#[test]
#[allow(clippy::too_many_lines)] // full end-to-end orchestration of AC-CLIPTYPE-1..3 in one isolated Wayland session
fn clipboard_type_end_to_end() -> TestResult {
    match std::env::var("NEODESK_CLIP_E2E_ROLE").as_deref() {
        Ok("target") => return run_target_window(),
        Ok("distractor") => return run_distractor_window(),
        Ok("locker") => return run_session_locker(),
        _ => {}
    }

    let Some((comp_bin, shell_bin, cli_bin)) = find_workspace_binaries() else {
        if std::env::var_os("NEODESK_REQUIRE_E2E").is_some() {
            return Err("workspace binaries neodesk-comp / neodesk-shell / neodesk not built".into());
        }
        return Ok(());
    };

    let tmp = tempfile::tempdir()?;
    let runtime = tmp.path().join("run");
    let config = tmp.path().join("config");
    let data = tmp.path().join("data");
    let state = tmp.path().join("state");
    let cache = tmp.path().join("cache");
    for d in [&runtime, &config, &data, &state, &cache] {
        fs::create_dir_all(d)?;
    }

    let wayland_name = "wayland-neodesk-clip-e2e";
    let comp_sock = runtime.join("neodesk-comp.sock");
    let events_sock = runtime.join("neodesk-comp-events.sock");
    let warm_sock = runtime.join(format!("neodesk-{}.sock", ipc::WARM_SOCKET));

    let (_dbus, dbus_addr) = spawn_dbus_session()?;

    let _comp = ChildGuard(
        Command::new(&comp_bin)
            .args([
                "--headless",
                "--width",
                "1280",
                "--height",
                "800",
                "--scale",
                "1",
                "--socket",
                wayland_name,
                "--ipc-socket",
                comp_sock.to_str().ok_or("utf8 comp_sock")?,
                "--events-socket",
                events_sock.to_str().ok_or("utf8 events_sock")?,
            ])
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_DATA_HOME", &data)
            .env("XDG_STATE_HOME", &state)
            .env("XDG_CACHE_HOME", &cache)
            .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    assert!(wait_for_socket(&comp_sock, Duration::from_secs(5)), "neodesk-comp control socket ready");
    assert!(wait_for_socket(&events_sock, Duration::from_secs(5)), "neodesk-comp events socket ready");

    let _shell = ChildGuard(
        Command::new(&shell_bin)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_DATA_HOME", &data)
            .env("XDG_STATE_HOME", &state)
            .env("XDG_CACHE_HOME", &cache)
            .env("WAYLAND_DISPLAY", wayland_name)
            .env("NEODESK_COMP_SOCKET", &comp_sock)
            .env("NEODESK_COMP_EVENTS_SOCKET", &events_sock)
            .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env_remove("DISPLAY")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    assert!(wait_for_socket(&warm_sock, Duration::from_secs(10)), "neodesk-shell warm socket ready");

    // Launch real focused GTK 4 TextView target window inside the headless compositor.
    let self_exe = std::env::current_exe()?;
    let out_path = tmp.path().join("typed.txt");
    let clear_path = tmp.path().join("clear.flag");
    let ready_path = tmp.path().join("target.ready");
    let _target = ChildGuard(
        Command::new(&self_exe)
            .args(["--exact", "clipboard_type_end_to_end", "--nocapture"])
            .env("NEODESK_CLIP_E2E_ROLE", "target")
            .env("NEODESK_CLIP_E2E_OUT", &out_path)
            .env("NEODESK_CLIP_E2E_CLEAR", &clear_path)
            .env("NEODESK_CLIP_E2E_READY", &ready_path)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", wayland_name)
            .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    assert!(wait_until(Duration::from_secs(8), || ready_path.exists()), "GTK TextView target window mapped");

    let comp_client = NeoDeskComp::new(&comp_sock);
    assert!(
        wait_until(Duration::from_secs(5), || {
            comp_client.active_window().ok().flatten().is_some_and(|w| w.title.contains("ClipTypeTarget"))
        }),
        "GTK TextView target window is active & focused in neodesk-comp"
    );

    // ── AC-CLIPTYPE-1: Multi-line ASCII + symbols + tabs + Unicode, clipboard unchanged ──
    let sample = "Hello, Café! €100\nLine 2\tOK";
    let copy_guard = spawn_wl_copy(&runtime, wayland_name, "text/plain;charset=utf-8", sample.as_bytes())?;

    let cli_out = Command::new(&cli_bin)
        .args(["clipboard", "type"])
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("WAYLAND_DISPLAY", wayland_name)
        .env("NEODESK_COMP_SOCKET", &comp_sock)
        .env("NEODESK_COMP_EVENTS_SOCKET", &events_sock)
        .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
        .output()?;
    assert!(
        cli_out.status.success(),
        "neodesk clipboard type CLI failed: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );

    assert!(
        wait_until(Duration::from_secs(6), || fs::read_to_string(&out_path).unwrap_or_default() == sample),
        "expected TextView buffer {:?}, got {:?}",
        sample,
        fs::read_to_string(&out_path).unwrap_or_default()
    );
    assert_eq!(
        read_wl_paste(&runtime, wayland_name)?,
        sample,
        "AC-CLIPTYPE-1: Wayland clipboard must remain untouched after typing"
    );
    drop(copy_guard);

    // ── AC-CLIPTYPE-2: Empty clipboard & non-text PNG clipboard notify without typing ──
    clear_target_buffer(&clear_path, &out_path)?;
    // Clear NeoDesk's clipboard-persistence manager (`H185`) before clearing the Wayland selection
    // so it does not re-offer the closed `wl-copy` source's text.
    let _ = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "clear-all"))?;
    clear_wl_clipboard(&runtime, wayland_name)?;
    let before_empty_notifs = notification_total(&warm_sock);
    let empty_reply = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "type"))?;
    assert_eq!(empty_reply.get("typed").and_then(serde_json::Value::as_bool), Some(false));
    assert_eq!(empty_reply.get("reason").and_then(serde_json::Value::as_str), Some("empty"));
    assert!(
        wait_until(Duration::from_secs(3), || notification_total(&warm_sock) > before_empty_notifs),
        "AC-CLIPTYPE-2: empty clipboard must emit a desktop notification"
    );
    assert_eq!(fs::read_to_string(&out_path).unwrap_or_default(), "");

    let img_guard = spawn_wl_copy(&runtime, wayland_name, "image/png", PNG_1X1)?;
    let before_img_notifs = notification_total(&warm_sock);
    let img_reply = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "type"))?;
    assert_eq!(img_reply.get("typed").and_then(serde_json::Value::as_bool), Some(false));
    assert_eq!(img_reply.get("reason").and_then(serde_json::Value::as_str), Some("non-text"));
    assert!(
        wait_until(Duration::from_secs(3), || notification_total(&warm_sock) > before_img_notifs),
        "AC-CLIPTYPE-2: non-text clipboard must emit a desktop notification"
    );
    assert_eq!(fs::read_to_string(&out_path).unwrap_or_default(), "");
    drop(img_guard);

    // ── AC-CLIPTYPE-3a: Mid-stream abort via `neodesk clipboard stop` ──
    clear_target_buffer(&clear_path, &out_path)?;
    let long_text = "x".repeat(300);
    let _long_guard = spawn_wl_copy(&runtime, wayland_name, "text/plain;charset=utf-8", long_text.as_bytes())?;
    let start_reply = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "type"))?;
    assert_eq!(start_reply.get("typed").and_then(serde_json::Value::as_bool), Some(true));
    thread::sleep(Duration::from_millis(240));
    let stop_reply = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "stop"))?;
    assert_eq!(stop_reply.get("stopped").and_then(serde_json::Value::as_bool), Some(true));
    thread::sleep(Duration::from_millis(200));
    let typed_after_stop = fs::read_to_string(&out_path).unwrap_or_default();
    assert!(
        typed_after_stop.len() < long_text.len(),
        "AC-CLIPTYPE-3: stop must abort mid-stream (typed {} of {})",
        typed_after_stop.len(),
        long_text.len()
    );

    // ── AC-CLIPTYPE-3b: Mid-stream abort on focus change (`ActiveWindowChanged`) ──
    clear_target_buffer(&clear_path, &out_path)?;
    let focus_start = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "type"))?;
    assert_eq!(focus_start.get("typed").and_then(serde_json::Value::as_bool), Some(true));
    thread::sleep(Duration::from_millis(200));
    let distractor_ready = tmp.path().join("distractor.ready");
    let distractor = ChildGuard(
        Command::new(&self_exe)
            .args(["--exact", "clipboard_type_end_to_end", "--nocapture"])
            .env("NEODESK_CLIP_E2E_ROLE", "distractor")
            .env("NEODESK_CLIP_E2E_READY", &distractor_ready)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", wayland_name)
            .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    assert!(wait_until(Duration::from_secs(5), || distractor_ready.exists()), "distractor window mapped");
    thread::sleep(Duration::from_millis(300));
    let typed_after_focus_loss = fs::read_to_string(&out_path).unwrap_or_default();
    assert!(
        typed_after_focus_loss.len() < long_text.len(),
        "AC-CLIPTYPE-3: focus change must abort mid-stream (typed {} of {})",
        typed_after_focus_loss.len(),
        long_text.len()
    );
    drop(distractor);

    // ── AC-CLIPTYPE-3c: Refuses typing while session is locked (`ext-session-lock-v1`) ──
    let lock_ready = tmp.path().join("lock.ready");
    let unlock_flag = tmp.path().join("unlock.flag");
    let _locker = ChildGuard(
        Command::new(&self_exe)
            .args(["--exact", "clipboard_type_end_to_end", "--nocapture"])
            .env("NEODESK_CLIP_E2E_ROLE", "locker")
            .env("NEODESK_CLIP_E2E_READY", &lock_ready)
            .env("NEODESK_CLIP_E2E_UNLOCK", &unlock_flag)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", wayland_name)
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    assert!(wait_until(Duration::from_secs(5), || lock_ready.exists()), "session lock acquired");
    assert!(matches!(comp_client.send(&Request::LockState)?, Reply::LockState { locked: true, .. }));
    let locked_reply = shell_call(&warm_sock, &ShellRequest::new("clipboard").with("action", "type"))?;
    assert_eq!(locked_reply.get("typed").and_then(serde_json::Value::as_bool), Some(false));
    assert_eq!(locked_reply.get("reason").and_then(serde_json::Value::as_str), Some("locked"));
    fs::write(&unlock_flag, b"1")?;

    Ok(())
}
