// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Apple `usbmuxd` TCP-to-Unix bridge (`127.0.0.1:27015` ↔ `/var/run/usbmuxd`) for Windows
//! iOS applications (Apple iTunes, Samsung Smart Switch, iMazing, etc., `H96` / `H90`).
//!
//! On Windows, `AppleMobileDeviceService.exe` listens on loopback TCP port `27015` speaking the
//! Apple usbmux v1 binary/plist protocol. On Linux, `usbmuxd` speaks the identical wire protocol on
//! `/var/run/usbmuxd`. Forwarding loopback `127.0.0.1:27015` directly to `/var/run/usbmuxd` lets
//! Windows iTunes and iOS backup/transfer tools natively discover, pair, trust, back up, and sync
//! USB-attached iPhones & iPads with zero VMs or USBIP workarounds.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use neodesk_core::paths;

/// Loopback TCP address Windows `MobileDevice.dll` / `iTunesMobileDevice.dll` connects to.
pub const DEFAULT_TCP_ADDR: &str = "127.0.0.1:27015";
/// Standard Linux `usbmuxd` Unix domain socket path.
pub const DEFAULT_USBMUX_SOCKET: &str = "/var/run/usbmuxd";

const USBMUX_HEADER_LEN: usize = 16;
const USBMUX_VERSION_PLIST: u32 = 1;
const USBMUX_MSG_PLIST: u32 = 8;

/// Run the loopback TCP (`127.0.0.1:27015`) ↔ Unix (`/var/run/usbmuxd`) bridge until stopped.
///
/// # Errors
/// Returns an error if binding the loopback TCP listener fails.
pub fn run_bridge(tcp_addr: &str, unix_path: &Path) -> Result<(), String> {
    let listener = TcpListener::bind(tcp_addr).map_err(|err| format!("bind usbmux TCP bridge on {tcp_addr}: {err}"))?;
    let unix_path = Arc::new(unix_path.to_path_buf());
    let connections = Arc::new(AtomicU64::new(0));
    for incoming in listener.incoming() {
        let Ok(tcp) = incoming else {
            continue;
        };
        let _ = tcp.set_nodelay(true);
        let socket_path = Arc::clone(&unix_path);
        let conn_id = connections.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = thread::Builder::new().name(format!("usbmux-conn-{conn_id}")).spawn(move || {
            let _ = proxy_connection(tcp, &socket_path);
        });
    }
    Ok(())
}

/// Handle to a running cancellable `usbmuxd` TCP bridge.
pub struct RunningBridge {
    /// Bound local TCP address (e.g. `127.0.0.1:27015`).
    pub local_addr: String,
    /// Cooperative shutdown flag.
    pub stop: Arc<AtomicBool>,
    /// Total client connections accepted.
    pub connections: Arc<AtomicU64>,
    /// Background accept-loop thread handle.
    pub handle: thread::JoinHandle<()>,
}

/// Spawn a cancellable bridge on `tcp_addr` → `unix_path` (used by tests & embedded callers).
///
/// # Errors
/// Returns an error if binding `tcp_addr` fails.
pub fn spawn_cancellable_bridge(tcp_addr: &str, unix_path: PathBuf) -> Result<RunningBridge, String> {
    let listener = TcpListener::bind(tcp_addr).map_err(|err| format!("bind {tcp_addr}: {err}"))?;
    let local_addr = listener.local_addr().map_err(|err| format!("local_addr: {err}"))?.to_string();
    listener.set_nonblocking(true).map_err(|err| format!("set_nonblocking: {err}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let connections = Arc::new(AtomicU64::new(0));
    let count_bg = Arc::clone(&connections);
    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((tcp, _)) => {
                    let _ = tcp.set_nonblocking(false);
                    let _ = tcp.set_nodelay(true);
                    count_bg.fetch_add(1, Ordering::Relaxed);
                    let p = unix_path.clone();
                    thread::spawn(move || {
                        let _ = proxy_connection(tcp, &p);
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });
    Ok(RunningBridge { local_addr, stop, connections, handle })
}

fn proxy_connection(tcp: TcpStream, unix_path: &Path) -> io::Result<()> {
    let unix = UnixStream::connect(unix_path)?;
    let mut tcp_read = tcp.try_clone()?;
    let mut tcp_write = tcp;
    let mut unix_read = unix.try_clone()?;
    let mut unix_write = unix;

    let forward = thread::spawn(move || {
        let _ = io::copy(&mut tcp_read, &mut unix_write);
        let _ = unix_write.shutdown(Shutdown::Write);
    });

    let _ = io::copy(&mut unix_read, &mut tcp_write);
    let _ = tcp_write.shutdown(Shutdown::Write);
    let _ = forward.join();
    Ok(())
}

/// Build an Apple usbmux v1 plist RPC packet (`header[16] || utf8_plist`).
#[must_use]
pub fn encode_plist_packet(tag: u32, plist_xml: &str) -> Vec<u8> {
    let payload = plist_xml.as_bytes();
    let total_len = u32::try_from(USBMUX_HEADER_LEN + payload.len()).unwrap_or(u32::MAX);
    let mut pkt = Vec::with_capacity(USBMUX_HEADER_LEN + payload.len());
    pkt.extend_from_slice(&total_len.to_le_bytes());
    pkt.extend_from_slice(&USBMUX_VERSION_PLIST.to_le_bytes());
    pkt.extend_from_slice(&USBMUX_MSG_PLIST.to_le_bytes());
    pkt.extend_from_slice(&tag.to_le_bytes());
    pkt.extend_from_slice(payload);
    pkt
}

/// Send a genuine Apple usbmuxd `ReadBUID` plist RPC over TCP `tcp_addr` and return the XML response.
///
/// # Errors
/// Returns a descriptive error string if the bridge or `usbmuxd` is unreachable or returns malformed framing.
pub fn probe_usbmux_plist(tcp_addr: &str, message_type: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(tcp_addr).map_err(|err| format!("connect {tcp_addr}: {err}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\
         <plist version=\"1.0\"><dict>\
         <key>BundleID</key><string>org.neodesk.Compat</string>\
         <key>ClientVersionString</key><string>NeoDesk 0.2</string>\
         <key>MessageType</key><string>{message_type}</string>\
         <key>ProgName</key><string>neodesk-compat</string>\
         <key>kLibUSBMuxVersion</key><integer>3</integer>\
         </dict></plist>"
    );
    let pkt = encode_plist_packet(1, &plist);
    stream.write_all(&pkt).map_err(|err| format!("write usbmux request: {err}"))?;

    let mut hdr = [0_u8; USBMUX_HEADER_LEN];
    stream.read_exact(&mut hdr).map_err(|err| format!("read usbmux response header: {err}"))?;
    let total_len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    if !(USBMUX_HEADER_LEN..=1024 * 1024).contains(&total_len) {
        return Err(format!("invalid usbmux response length: {total_len}"));
    }
    let mut body = vec![0_u8; total_len - USBMUX_HEADER_LEN];
    stream.read_exact(&mut body).map_err(|err| format!("read usbmux response body: {err}"))?;
    String::from_utf8(body).map_err(|err| format!("invalid utf-8 plist response: {err}"))
}

fn copy_dir_contents(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_contents(&entry.path(), &target)?;
        } else {
            let _ = fs::copy(entry.path(), target);
        }
    }
    Ok(())
}

/// Register Apple Mobile Device Support shared DLL paths in the Windows prefix so `iTunes.exe`
/// loads `MobileDevice.dll` and connects directly to NeoDesk's live `127.0.0.1:27015` USB bridge.
pub fn configure_apple_mobile_device_registry<S: std::hash::BuildHasher>(pfx: &Path, env: &HashMap<String, String, S>) {
    let headless = crate::headless_wine_env(env);
    let regs = [
        ("HKLM\\SOFTWARE\\Apple Inc.\\Apple Application Support", "InstallDir", "C:\\Program Files\\iTunes\\"),
        (
            "HKLM\\SOFTWARE\\Apple Inc.\\Apple Mobile Device Support",
            "InstallDir",
            "C:\\Program Files\\Common Files\\Apple\\Mobile Device Support\\",
        ),
        (
            "HKLM\\SOFTWARE\\Apple Inc.\\Apple Mobile Device Support\\Shared",
            "MobileDeviceDLL",
            "C:\\Program Files\\Common Files\\Apple\\Mobile Device Support\\MobileDevice.dll",
        ),
        (
            "HKLM\\SOFTWARE\\Apple Inc.\\Apple Mobile Device Support\\Shared",
            "iTunesMobileDeviceDLL",
            "C:\\Program Files\\Common Files\\Apple\\Mobile Device Support\\MobileDevice.dll",
        ),
        (
            "HKLM\\SOFTWARE\\Apple Inc.\\Apple Mobile Device Support\\Shared",
            "AirTrafficHostDLL",
            "C:\\Program Files\\Common Files\\Apple\\Mobile Device Support\\AirTrafficHost.dll",
        ),
    ];
    for (key, value, data) in regs {
        let _ = Command::new("wine")
            .args(["reg", "add", key, "/v", value, "/d", data, "/f"])
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    // Disable the Windows kernel service stub so MobileDevice.dll connects straight to NeoDesk's
    // loopback usbmuxd bridge (`127.0.0.1:27015` -> `/var/run/usbmuxd`).
    let _ = Command::new("wine")
        .args([
            "reg",
            "add",
            "HKLM\\System\\CurrentControlSet\\Services\\Apple Mobile Device Service",
            "/v",
            "Start",
            "/t",
            "REG_DWORD",
            "/d",
            "4",
            "/f",
        ])
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = pfx;
    crate::run_wineserver_wait(&headless);
}

/// Detect official Apple `iTunes64Setup.exe` / `iCloudSetup.exe` SFX bundles, install their MSIs
/// cleanly (staging `AppleMobileDeviceSupport64.msi` via administrative unpack to avoid Windows
/// kernel `.sys` USB driver errors), and wire live USB iPhone/iPad support automatically (`H96`).
///
/// # Errors
/// Returns an error if unpacking or installing the Apple MSI bundle fails.
pub fn install_apple_bundle_if_applicable<S: std::hash::BuildHasher>(
    installer: &Path,
    pfx: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) -> Result<bool, String> {
    let fname = installer.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
    let is_exe = installer.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    let is_itunes = is_exe && fname.contains("itunes");
    let is_icloud = is_exe && fname.contains("icloud");
    if (!is_itunes && !is_icloud) || !crate::binary_in_path("7z") {
        return Ok(false);
    }

    let tmp = pfx.join(".apple-bundle-unpack");
    let _ = paths::remove_tree(&tmp);
    fs::create_dir_all(&tmp).map_err(|err| format!("create unpack dir: {err}"))?;
    progress("Unpacking Apple installer components…");
    let ok = Command::new("7z")
        .arg("x")
        .arg("-y")
        .arg(format!("-o{}", tmp.display()))
        .arg(installer)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = paths::remove_tree(&tmp);
        return Ok(false);
    }

    let has_itunes_msi = tmp.join("iTunes64.msi").is_file();
    let has_icloud_msi = tmp.join("iCloud64.msi").is_file();
    if !has_itunes_msi && !has_icloud_msi {
        let _ = paths::remove_tree(&tmp);
        return Ok(false);
    }

    let headless = crate::headless_wine_env(env);
    let run_msi = |msi: &Path, extra: &[&str]| {
        let _ = Command::new("wine")
            .args(["msiexec"])
            .args(extra)
            .arg(crate::unix_to_wine_path(&msi.to_string_lossy()))
            .arg("/qn")
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };

    if has_itunes_msi {
        progress("Installing Apple iTunes and iOS USB support…");
        run_msi(&tmp.join("iTunes64.msi"), &["/i"]);
        let amds_msi = tmp.join("AppleMobileDeviceSupport64.msi");
        if amds_msi.is_file() {
            let admin_dir = pfx.join("pfx/drive_c/AMDSAdmin");
            let _ = paths::remove_tree(&admin_dir);
            let _ = Command::new("wine")
                .args(["msiexec", "/a"])
                .arg(crate::unix_to_wine_path(&amds_msi.to_string_lossy()))
                .args(["/qn", "TARGETDIR=C:\\AMDSAdmin"])
                .env_clear()
                .envs(&headless)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let src = admin_dir.join("Common Files/Apple/Mobile Device Support");
            let dst = pfx.join("pfx/drive_c/Program Files/Common Files/Apple/Mobile Device Support");
            if src.is_dir() {
                let _ = copy_dir_contents(&src, &dst);
            }
            let _ = paths::remove_tree(&admin_dir);
            configure_apple_mobile_device_registry(pfx, env);
        }
    } else if has_icloud_msi {
        progress("Installing Apple iCloud for Windows…");
        for msi_name in
            ["AppleApplicationSupport.msi", "AppleApplicationSupport64.msi", "Bonjour64.msi", "iCloud64.msi"]
        {
            let msi = tmp.join(msi_name);
            if msi.is_file() {
                run_msi(&msi, &["/i"]);
            }
        }
    }

    let _ = paths::remove_tree(&tmp);
    // Kill lingering mDNSResponder / iCloudServices background services cleanly after silent setup.
    let _ = Command::new("wineserver")
        .arg("-k")
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn tcp_bridge_forwards_usbmux_plist_rpc_bidirectionally() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sock_path = tmp.path().join("mock-usbmuxd");
        let unix_listener = UnixListener::bind(&sock_path).expect("bind mock unix socket");

        // Mock usbmuxd responding to ReadBUID with a valid plist packet.
        let server = thread::spawn(move || {
            let (mut conn, _) = unix_listener.accept().expect("accept");
            let mut hdr = [0_u8; USBMUX_HEADER_LEN];
            conn.read_exact(&mut hdr).expect("read hdr");
            let total_len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            let mut req_body = vec![0_u8; total_len - USBMUX_HEADER_LEN];
            conn.read_exact(&mut req_body).expect("read body");
            assert!(String::from_utf8_lossy(&req_body).contains("<string>ReadBUID</string>"));
            let reply = encode_plist_packet(
                1,
                "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>BUID</key><string>NEODESK-TEST-BUID</string></dict></plist>",
            );
            conn.write_all(&reply).expect("write reply");
        });

        let bridge = spawn_cancellable_bridge("127.0.0.1:0", sock_path).expect("spawn bridge");
        let resp = probe_usbmux_plist(&bridge.local_addr, "ReadBUID").expect("probe ReadBUID");
        assert!(resp.contains("NEODESK-TEST-BUID"));
        assert_eq!(bridge.connections.load(Ordering::Relaxed), 1);

        bridge.stop.store(true, Ordering::Relaxed);
        let _ = bridge.handle.join();
        let _ = server.join();
    }
}
