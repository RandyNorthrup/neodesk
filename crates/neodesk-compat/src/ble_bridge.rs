// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Host-Safe Linux BLE 5.2 Virtual HCI Bridge & Direct Kernel L2CAP ATT Engine (`H139`).
//!
//! Exposes a standard Bluetooth 5.2 HCI H4 Unix domain socket (`neodesk-compat --ble-bridge`) for
//! Waydroid Android 13 (`android.hardware.bluetooth@1.1-service.neodesk`) and native tools:
//! - **Zero disruption to host Bluetooth (`bluetoothd` / A2DP headphones):** Never claims
//!   `HCI_CHANNEL_USER` on `hci0` or modifies controller ownership.
//! - **Shared BLE Discovery via BlueZ D-Bus (`org.bluez`):** Runs LE-only passive discovery while
//!   scanning is requested and synthesizes Bluetooth 5.2 Legacy & Extended Advertising Reports.
//! - **Direct Linux Kernel L2CAP ATT (`AF_BLUETOOTH`, `SOCK_SEQPACKET`, `CID=4`, `BT_SECURITY_LOW`):**
//!   Connects directly to BLE peripherals at MTU 512 in `< 0.5 s` without tripping BlueZ's
//!   `Device1.Connect()` HOGP (`0x1812`) bonding hang.

#![allow(unsafe_code)] // isolated Linux AF_BLUETOOTH L2CAP socket syscalls; every call validates arguments & bounds

use std::collections::HashMap;
use std::ffi::{c_int, c_void};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use glib::variant::ToVariant as _;
use neodesk_compat_core::ble_hci::{
    BleAddrType, BleDeviceAd, ControllerAction, DEFAULT_BD_ADDR_LE, DiscoveredService, H4Packet,
    HCI_ERR_REMOTE_USER_TERMINATED, L2CAP_CID_ATT, VirtualBleController, att_discover_primary_services_req,
    att_exchange_mtu_req, format_bd_addr_le, parse_att_exchange_mtu_rsp, parse_att_primary_services_rsp,
    parse_bd_addr_le,
};

/// Default runtime Unix socket path for the Waydroid / NeoDesk BLE HCI bridge.
pub const DEFAULT_BLE_SOCKET_NAME: &str = "neodesk-ble-hci.sock";

const AF_BLUETOOTH: c_int = 31;
const SOCK_SEQPACKET: c_int = 5;
const SOCK_CLOEXEC: c_int = 0o2_000_000;
const BTPROTO_L2CAP: c_int = 0;
const SOL_SOCKET: c_int = 1;
const SO_ERROR: c_int = 4;
const SOL_BLUETOOTH: c_int = 274;
const BT_SECURITY: c_int = 4;
const BT_SECURITY_LOW: u8 = 1;
const BT_SNDMTU: c_int = 12;
const BT_RCVMTU: c_int = 13;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const O_NONBLOCK: c_int = 0o4000;
const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const SHUT_RDWR: c_int = 2;

#[repr(C)]
#[allow(clippy::struct_field_names)] // matches Linux kernel <bluetooth/l2cap.h> struct sockaddr_l2
struct SockAddrL2 {
    l2_family: u16,
    l2_psm: u16,
    l2_bdaddr: [u8; 6],
    l2_cid: u16,
    l2_bdaddr_type: u8,
}

#[repr(C)]
struct BtSecurity {
    level: u8,
    key_size: u8,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn socket(domain: c_int, ty: c_int, protocol: c_int) -> c_int;
    fn bind(sockfd: c_int, addr: *const SockAddrL2, addrlen: u32) -> c_int;
    fn connect(sockfd: c_int, addr: *const SockAddrL2, addrlen: u32) -> c_int;
    fn setsockopt(sockfd: c_int, level: c_int, optname: c_int, optval: *const c_void, optlen: u32) -> c_int;
    fn getsockopt(sockfd: c_int, level: c_int, optname: c_int, optval: *mut c_void, optlen: *mut u32) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn shutdown(fd: c_int, how: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
}

/// Owned Linux kernel L2CAP ATT (`CID=4`) `SOCK_SEQPACKET` connection.
pub struct L2capAttSocket {
    fd: c_int,
}

impl L2capAttSocket {
    /// Open a direct Linux kernel L2CAP ATT (`CID=4`, `BT_SECURITY_LOW`, MTU `512`) socket to `addr_le`.
    ///
    /// # Errors
    /// Returns a descriptive error if socket creation, bind, security option, or LE connect fails/times out.
    pub fn connect(addr_le: [u8; 6], addr_type: BleAddrType, timeout: Duration) -> Result<Self, String> {
        let fd = unsafe { socket(AF_BLUETOOTH, SOCK_SEQPACKET | SOCK_CLOEXEC, BTPROTO_L2CAP) };
        if fd < 0 {
            return Err(format!("socket(AF_BLUETOOTH, BTPROTO_L2CAP): {}", io::Error::last_os_error()));
        }
        let sock = Self { fd };

        // Bind local endpoint to ATT fixed channel CID=4 on any available adapter (BDADDR_ANY).
        let local = SockAddrL2 {
            l2_family: u16::try_from(AF_BLUETOOTH).unwrap_or(31),
            l2_psm: 0,
            l2_bdaddr: [0_u8; 6],
            l2_cid: L2CAP_CID_ATT.to_le(),
            l2_bdaddr_type: BleAddrType::Public.to_linux_l2cap(),
        };
        let l2_len = u32::try_from(size_of::<SockAddrL2>()).unwrap_or(14);
        if unsafe { bind(sock.fd, &raw const local, l2_len) } < 0 {
            return Err(format!("bind(L2CAP CID=4): {}", io::Error::last_os_error()));
        }

        // Request BT_SECURITY_LOW (unencrypted direct ATT) so HOGP-advertising peripherals never block on bonding.
        let sec = BtSecurity { level: BT_SECURITY_LOW, key_size: 0 };
        let sec_len = u32::try_from(size_of::<BtSecurity>()).unwrap_or(2);
        let _ = unsafe { setsockopt(sock.fd, SOL_BLUETOOTH, BT_SECURITY, (&raw const sec).cast::<c_void>(), sec_len) };

        // Hint 512-byte ATT MTU to the kernel L2CAP layer (best-effort; kernel negotiates safely if unsupported).
        let mtu: u16 = 512;
        let mtu_len = u32::try_from(size_of::<u16>()).unwrap_or(2);
        let _ = unsafe { setsockopt(sock.fd, SOL_BLUETOOTH, BT_RCVMTU, (&raw const mtu).cast::<c_void>(), mtu_len) };
        let _ = unsafe { setsockopt(sock.fd, SOL_BLUETOOTH, BT_SNDMTU, (&raw const mtu).cast::<c_void>(), mtu_len) };

        // Non-blocking connect with bounded poll timeout so unreachable peers fail cleanly.
        let flags = unsafe { fcntl(sock.fd, F_GETFL) };
        if flags >= 0 {
            let _ = unsafe { fcntl(sock.fd, F_SETFL, flags | O_NONBLOCK) };
        }

        let remote = SockAddrL2 {
            l2_family: u16::try_from(AF_BLUETOOTH).unwrap_or(31),
            l2_psm: 0,
            l2_bdaddr: addr_le,
            l2_cid: L2CAP_CID_ATT.to_le(),
            l2_bdaddr_type: addr_type.to_linux_l2cap(),
        };
        let rc = unsafe { connect(sock.fd, &raw const remote, l2_len) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(115) {
                // 115 = EINPROGRESS on Linux
                return Err(format!("connect({}, {addr_type:?}): {err}", format_bd_addr_le(addr_le)));
            }
            let timeout_ms = c_int::try_from(timeout.as_millis()).unwrap_or(5_000).max(100);
            let mut pfd = PollFd { fd: sock.fd, events: POLLOUT, revents: 0 };
            let prc = unsafe { poll(&raw mut pfd, 1, timeout_ms) };
            if prc == 0 {
                return Err(format!("connect({}) timed out after {} ms", format_bd_addr_le(addr_le), timeout_ms));
            }
            if prc < 0 {
                return Err(format!("poll(connect {}): {}", format_bd_addr_le(addr_le), io::Error::last_os_error()));
            }
            let mut so_err: c_int = 0;
            let mut opt_len = u32::try_from(size_of::<c_int>()).unwrap_or(4);
            if unsafe {
                getsockopt(sock.fd, SOL_SOCKET, SO_ERROR, (&raw mut so_err).cast::<c_void>(), &raw mut opt_len)
            } < 0
            {
                return Err(format!("getsockopt(SO_ERROR): {}", io::Error::last_os_error()));
            }
            if so_err != 0 {
                return Err(format!(
                    "connect({}, {addr_type:?}): {}",
                    format_bd_addr_le(addr_le),
                    io::Error::from_raw_os_error(so_err)
                ));
            }
        }

        // Restore blocking mode for clean seqpacket read/write loops.
        if flags >= 0 {
            let _ = unsafe { fcntl(sock.fd, F_SETFL, flags & !O_NONBLOCK) };
        }
        Ok(sock)
    }

    /// Write one complete ATT PDU datagram to the L2CAP ATT `SOCK_SEQPACKET` socket.
    ///
    /// # Errors
    /// Returns an `io::Error` if the kernel socket write fails.
    pub fn send_pdu(&self, pdu: &[u8]) -> io::Result<()> {
        if pdu.is_empty() {
            return Ok(());
        }
        let n = unsafe { write(self.fd, pdu.as_ptr().cast::<c_void>(), pdu.len()) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Read one complete ATT PDU datagram, waiting up to `timeout` (`Ok(None)` on timeout, `Ok(Some(vec![]))` on EOF).
    ///
    /// # Errors
    /// Returns an `io::Error` if polling or reading fails.
    pub fn recv_pdu(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let timeout_ms = c_int::try_from(timeout.as_millis()).unwrap_or(250);
        let mut pfd = PollFd { fd: self.fd, events: POLLIN, revents: 0 };
        let prc = unsafe { poll(&raw mut pfd, 1, timeout_ms) };
        if prc == 0 {
            return Ok(None);
        }
        if prc < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0_u8; 600];
        let n = unsafe { read(self.fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            #[allow(clippy::cast_sign_loss)] // n >= 0 checked above
            buf.truncate(n as usize);
            Ok(Some(buf))
        }
    }

    /// Shut down both halves of the kernel L2CAP socket to wake any blocked reader thread.
    pub fn shutdown_both(&self) {
        let _ = unsafe { shutdown(self.fd, SHUT_RDWR) };
    }
}

impl Drop for L2capAttSocket {
    fn drop(&mut self) {
        let _ = unsafe { close(self.fd) };
    }
}

/// Resolve the default per-user runtime path for the NeoDesk BLE HCI Unix socket.
#[must_use]
pub fn default_socket_path() -> PathBuf {
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
        && !runtime.is_empty()
    {
        return PathBuf::from(runtime).join(DEFAULT_BLE_SOCKET_NAME);
    }
    PathBuf::from("/run").join(DEFAULT_BLE_SOCKET_NAME)
}

/// Read the host's primary Bluetooth adapter address from BlueZ D-Bus (`org.bluez.Adapter1.Address`),
/// falling back to `/sys/class/bluetooth/hci0/address` and [`DEFAULT_BD_ADDR_LE`] if unavailable.
#[must_use]
pub fn read_host_bd_addr_le() -> [u8; 6] {
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
        && let Some(adapter_path) = find_bluez_adapter(&bus)
        && let Ok(reply) = bus.call_sync(
            Some("org.bluez"),
            &adapter_path,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&("org.bluez.Adapter1", "Address").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            1_500,
            gio::Cancellable::NONE,
        )
        && let Some(val) = reply.child_value(0).as_variant()
        && let Some(addr_str) = val.str()
        && let Some(parsed) = parse_bd_addr_le(addr_str)
    {
        return parsed;
    }
    fs::read_to_string("/sys/class/bluetooth/hci0/address")
        .ok()
        .and_then(|raw| parse_bd_addr_le(raw.trim()))
        .unwrap_or(DEFAULT_BD_ADDR_LE)
}

/// Result of directly probing a BLE peripheral via kernel L2CAP ATT (`CID=4`, `BT_SECURITY_LOW`).
#[derive(Debug, Clone)]
pub struct BleProbeReport {
    /// Target MAC address string.
    pub address: String,
    /// BLE address type used for the connection.
    pub address_type: BleAddrType,
    /// Negotiated ATT MTU (`23..=512`).
    pub mtu: u16,
    /// Discovered GATT Primary Services.
    pub services: Vec<DiscoveredService>,
    /// Total elapsed connection + discovery latency in milliseconds.
    pub elapsed_ms: u64,
}

/// Directly connect to a BLE peripheral via Linux kernel L2CAP ATT (`CID=4`, `BT_SECURITY_LOW`),
/// negotiate MTU `512`, and enumerate all GATT Primary Services without invoking BlueZ `Device1.Connect()`.
///
/// # Errors
/// Returns an error if the MAC address is invalid or the L2CAP ATT connection fails.
pub fn probe_ble_device(mac: &str, preferred_type: Option<BleAddrType>) -> Result<BleProbeReport, String> {
    let addr_le = parse_bd_addr_le(mac).ok_or_else(|| format!("invalid Bluetooth MAC address: {mac}"))?;
    let started = Instant::now();
    let order = match preferred_type {
        Some(BleAddrType::Random) => [BleAddrType::Random, BleAddrType::Public],
        Some(BleAddrType::Public) | None => [BleAddrType::Public, BleAddrType::Random],
    };

    let (sock, used_type) = match L2capAttSocket::connect(addr_le, order[0], Duration::from_secs(5)) {
        Ok(s) => (s, order[0]),
        Err(first_err) if preferred_type.is_none() => {
            match L2capAttSocket::connect(addr_le, order[1], Duration::from_secs(5)) {
                Ok(s) => (s, order[1]),
                Err(second_err) => return Err(format!("{first_err}; fallback: {second_err}")),
            }
        }
        Err(err) => return Err(err),
    };

    // ATT Exchange MTU Request (client RX MTU = 512).
    let mut mtu = 23_u16;
    if sock.send_pdu(&att_exchange_mtu_req(512)).is_ok()
        && let Ok(Some(rsp)) = sock.recv_pdu(Duration::from_secs(2))
        && let Some(server_mtu) = parse_att_exchange_mtu_rsp(&rsp)
    {
        mtu = server_mtu.clamp(23, 512);
    }

    // Enumerate GATT Primary Services (`0x2800`) from handle 0x0001..=0xFFFF.
    let mut services = Vec::new();
    let mut start = 0x0001_u16;
    for _ in 0..32 {
        if sock.send_pdu(&att_discover_primary_services_req(start, 0xFFFF)).is_err() {
            break;
        }
        let Ok(Some(rsp)) = sock.recv_pdu(Duration::from_secs(2)) else {
            break;
        };
        if rsp.is_empty() || rsp[0] == 0x01 {
            // 0x01 = ATT Error Response (e.g., 0x0A Attribute Not Found -> end of table).
            break;
        }
        let batch = parse_att_primary_services_rsp(&rsp);
        if batch.is_empty() {
            break;
        }
        let max_end = batch.iter().map(|s| s.end_handle).max().unwrap_or(0xFFFF);
        services.extend(batch);
        if max_end == 0xFFFF {
            break;
        }
        start = max_end.saturating_add(1);
    }

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(BleProbeReport { address: format_bd_addr_le(addr_le), address_type: used_type, mtu, services, elapsed_ms })
}

/// Query all currently known BLE peripherals from host BlueZ D-Bus (`org.bluez`) read-only.
#[must_use]
pub fn snapshot_bluez_ble_devices() -> Vec<BleDeviceAd> {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) else {
        return Vec::new();
    };
    let Ok(reply) = bus.call_sync(
        Some("org.bluez"),
        "/",
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
        None,
        gio::DBusCallFlags::NONE,
        3_000,
        gio::Cancellable::NONE,
    ) else {
        return Vec::new();
    };
    parse_bluez_managed_objects(&reply)
}

/// Find the first BlueZ adapter object path (typically `/org/bluez/hci0`).
fn find_bluez_adapter(bus: &gio::DBusConnection) -> Option<String> {
    let reply = bus
        .call_sync(
            Some("org.bluez"),
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            None,
            None,
            gio::DBusCallFlags::NONE,
            2_000,
            gio::Cancellable::NONE,
        )
        .ok()?;
    let objects = reply.child_value(0);
    for i in 0..objects.n_children() {
        let entry = objects.child_value(i);
        let Some(path) = entry.child_value(0).str().map(str::to_owned) else {
            continue;
        };
        let ifaces = entry.child_value(1);
        for j in 0..ifaces.n_children() {
            if ifaces.child_value(j).child_value(0).str() == Some("org.bluez.Adapter1") {
                return Some(path);
            }
        }
    }
    None
}

/// Keep the system `GDBusConnection` alive across `StartDiscovery` -> `StopDiscovery`, because BlueZ
/// automatically cancels discovery the instant the requesting D-Bus connection disconnects.
static ACTIVE_DISCOVERY_BUS: Mutex<Option<gio::DBusConnection>> = Mutex::new(None);

fn bluez_set_le_discovery(active: bool) {
    let mut guard = match ACTIVE_DISCOVERY_BUS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if active {
        let bus = match guard.clone() {
            Some(existing) if !existing.is_closed() => existing,
            _ => match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
                Ok(b) => b,
                Err(_) => return,
            },
        };
        let Some(adapter_path) = find_bluez_adapter(&bus) else {
            return;
        };
        let dict = glib::VariantDict::new(None);
        dict.insert("Transport", "le");
        dict.insert("DuplicateData", true);
        let filter = glib::Variant::tuple_from_iter([dict.end()]);
        let _ = bus.call_sync(
            Some("org.bluez"),
            &adapter_path,
            "org.bluez.Adapter1",
            "SetDiscoveryFilter",
            Some(&filter),
            None,
            gio::DBusCallFlags::NONE,
            2_000,
            gio::Cancellable::NONE,
        );
        let _ = bus.call_sync(
            Some("org.bluez"),
            &adapter_path,
            "org.bluez.Adapter1",
            "StartDiscovery",
            None,
            None,
            gio::DBusCallFlags::NONE,
            2_000,
            gio::Cancellable::NONE,
        );
        *guard = Some(bus);
    } else if let Some(bus) = guard.take()
        && !bus.is_closed()
        && let Some(adapter_path) = find_bluez_adapter(&bus)
    {
        let _ = bus.call_sync(
            Some("org.bluez"),
            &adapter_path,
            "org.bluez.Adapter1",
            "StopDiscovery",
            None,
            None,
            gio::DBusCallFlags::NONE,
            2_000,
            gio::Cancellable::NONE,
        );
    }
}

/// Perform a bounded host-safe LE-only discovery scan via BlueZ D-Bus (`seconds` clamped to `1..=15`)
/// without disturbing connected Bluetooth Classic / A2DP audio devices.
#[must_use]
pub fn scan_ble_devices(seconds: u64) -> Vec<BleDeviceAd> {
    let duration = Duration::from_secs(seconds.clamp(1, 15));
    bluez_set_le_discovery(true);
    thread::sleep(duration);
    let devices = snapshot_bluez_ble_devices();
    bluez_set_le_discovery(false);
    devices
}

fn parse_bluez_managed_objects(reply: &glib::Variant) -> Vec<BleDeviceAd> {
    let mut found = Vec::new();
    let objects = reply.child_value(0);
    for i in 0..objects.n_children() {
        let entry = objects.child_value(i);
        let ifaces = entry.child_value(1);
        for j in 0..ifaces.n_children() {
            let iface = ifaces.child_value(j);
            if iface.child_value(0).str() != Some("org.bluez.Device1") {
                continue;
            }
            let props = iface.child_value(1);
            if let Some(ad) = parse_device1_props(&props) {
                found.push(ad);
            }
        }
    }
    found
}

fn parse_device1_props(props: &glib::Variant) -> Option<BleDeviceAd> {
    let mut addr_str = None;
    let mut addr_type_str = None;
    let mut name = None;
    let mut alias = None;
    let mut rssi: Option<i16> = None;
    let mut uuids = Vec::new();
    let mut mfg = Vec::new();
    let mut svc_data = Vec::new();
    let mut is_ble_hint = false;

    for k in 0..props.n_children() {
        let kv = props.child_value(k);
        let key_v = kv.child_value(0);
        let Some(key) = key_v.str() else {
            continue;
        };
        let val = kv.child_value(1).as_variant()?;
        match key {
            "Address" => addr_str = val.str().map(str::to_owned),
            "AddressType" => {
                addr_type_str = val.str().map(str::to_owned);
                is_ble_hint = true;
            }
            "Name" => name = val.str().map(str::to_owned),
            "Alias" => alias = val.str().map(str::to_owned),
            "RSSI" => {
                rssi = val.get::<i16>();
                is_ble_hint = true;
            }
            "UUIDs" => {
                for idx in 0..val.n_children() {
                    if let Some(u) = val.child_value(idx).str() {
                        uuids.push(u.to_owned());
                    }
                }
            }
            "ManufacturerData" => {
                is_ble_hint = true;
                for idx in 0..val.n_children() {
                    let item = val.child_value(idx);
                    if let Some(company) = item.child_value(0).get::<u16>()
                        && let Some(bytes_v) = item.child_value(1).as_variant()
                    {
                        let mut payload = Vec::with_capacity(bytes_v.n_children());
                        for b in 0..bytes_v.n_children() {
                            if let Some(byte) = bytes_v.child_value(b).get::<u8>() {
                                payload.push(byte);
                            }
                        }
                        mfg.push((company, payload));
                    }
                }
            }
            "ServiceData" => {
                is_ble_hint = true;
                for idx in 0..val.n_children() {
                    let item = val.child_value(idx);
                    if let Some(uuid_s) = item.child_value(0).str()
                        && let Some(u16_val) = neodesk_compat_core::ble_hci::parse_uuid16(uuid_s)
                        && let Some(bytes_v) = item.child_value(1).as_variant()
                    {
                        let mut payload = Vec::with_capacity(bytes_v.n_children());
                        for b in 0..bytes_v.n_children() {
                            if let Some(byte) = bytes_v.child_value(b).get::<u8>() {
                                payload.push(byte);
                            }
                        }
                        svc_data.push((u16_val, payload));
                    }
                }
            }
            _ => {}
        }
    }

    // Filter out pure BR/EDR devices that lack BLE RSSI/adv metadata.
    if !is_ble_hint && rssi.is_none() {
        return None;
    }
    let addr_le = parse_bd_addr_le(addr_str.as_deref()?)?;
    let addr_type = addr_type_str.as_deref().map_or(BleAddrType::Public, BleAddrType::from_bluez);
    #[allow(clippy::cast_possible_truncation)] // clamped to i8 range
    let rssi_i8 = rssi.unwrap_or(-60).clamp(-127, 20) as i8;
    let display_name = name.or(alias);
    Some(BleDeviceAd {
        addr_le,
        addr_type,
        name: display_name,
        rssi: rssi_i8,
        uuids,
        manufacturer_data: mfg,
        service_data_16: svc_data,
    })
}

/// Convert discovered BLE advertisements to JSON for `--ble-scan`.
#[must_use]
pub fn devices_to_json(devices: &[BleDeviceAd]) -> serde_json::Value {
    let items: Vec<serde_json::Value> = devices
        .iter()
        .map(|d| {
            serde_json::json!({
                "address": format_bd_addr_le(d.addr_le),
                "address_type": match d.addr_type {
                    BleAddrType::Public => "public",
                    BleAddrType::Random => "random",
                },
                "name": d.name,
                "rssi": d.rssi,
                "uuids": d.uuids,
            })
        })
        .collect();
    serde_json::Value::Array(items)
}

/// Convert a [`BleProbeReport`] to JSON for `--ble-probe`.
#[must_use]
pub fn probe_report_to_json(report: &BleProbeReport) -> serde_json::Value {
    let services: Vec<serde_json::Value> = report
        .services
        .iter()
        .map(|s| {
            serde_json::json!({
                "start_handle": format!("0x{:04X}", s.start_handle),
                "end_handle": format!("0x{:04X}", s.end_handle),
                "uuid": s.uuid,
            })
        })
        .collect();
    serde_json::json!({
        "address": report.address,
        "address_type": match report.address_type {
            BleAddrType::Public => "public",
            BleAddrType::Random => "random",
        },
        "mtu": report.mtu,
        "elapsed_ms": report.elapsed_ms,
        "services": services,
    })
}

fn write_packets(writer: &Mutex<UnixStream>, packets: &[H4Packet]) -> io::Result<()> {
    let mut guard = writer.lock().map_err(|_| io::Error::other("HCI writer mutex poisoned"))?;
    for pkt in packets {
        guard.write_all(&pkt.encode())?;
    }
    guard.flush()
}

/// Serve one connected HCI H4 Unix client (`android.hardware.bluetooth@1.1-service.neodesk` or test harness).
fn serve_hci_client(stream: UnixStream, bd_addr_le: [u8; 6]) -> io::Result<()> {
    let mut reader = stream.try_clone()?;
    let writer = Arc::new(Mutex::new(stream));
    let ctrl = Arc::new(Mutex::new(VirtualBleController::new(bd_addr_le)));
    let active_socks: Arc<Mutex<HashMap<u16, Arc<L2capAttSocket>>>> = Arc::new(Mutex::new(HashMap::new()));
    let scanning = Arc::new(AtomicBool::new(false));
    let alive = Arc::new(AtomicBool::new(true));

    // Background scan reporter: pushes BlueZ BLE snapshots as HCI Advertising Reports only while scanning is active.
    let scan_ctrl = Arc::clone(&ctrl);
    let scan_writer = Arc::clone(&writer);
    let scan_flag = Arc::clone(&scanning);
    let scan_alive = Arc::clone(&alive);
    let scan_thread = thread::spawn(move || {
        while scan_alive.load(Ordering::Relaxed) {
            if scan_flag.load(Ordering::Relaxed) {
                let devices = snapshot_bluez_ble_devices();
                let mut reports = Vec::new();
                if let Ok(guard) = scan_ctrl.lock() {
                    for dev in &devices {
                        if let Some(ev) = guard.build_advertising_report(dev) {
                            reports.push(ev);
                        }
                    }
                }
                if !reports.is_empty() && write_packets(&scan_writer, &reports).is_err() {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(800));
        }
    });

    let mut rx_buf = Vec::with_capacity(2048);
    let mut chunk = [0_u8; 1024];
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        rx_buf.extend_from_slice(&chunk[..n]);
        while let Ok(Some((pkt, consumed))) = H4Packet::try_decode(&rx_buf) {
            rx_buf.drain(..consumed);
            let output = {
                let Ok(mut guard) = ctrl.lock() else {
                    break;
                };
                guard.handle_packet(&pkt)
            };
            if !output.responses.is_empty() && write_packets(&writer, &output.responses).is_err() {
                break;
            }
            for action in output.actions {
                execute_action(action, &ctrl, &writer, &active_socks, &scanning);
            }
        }
    }

    alive.store(false, Ordering::Relaxed);
    if scanning.swap(false, Ordering::Relaxed) {
        bluez_set_le_discovery(false);
    }
    if let Ok(mut map) = active_socks.lock() {
        for (_, sock) in map.drain() {
            sock.shutdown_both();
        }
    }
    let _ = scan_thread.join();
    Ok(())
}

fn execute_action(
    action: ControllerAction,
    ctrl: &Arc<Mutex<VirtualBleController>>,
    writer: &Arc<Mutex<UnixStream>>,
    active_socks: &Arc<Mutex<HashMap<u16, Arc<L2capAttSocket>>>>,
    scanning: &Arc<AtomicBool>,
) {
    match action {
        ControllerAction::StartLeScan => {
            if !scanning.swap(true, Ordering::Relaxed) {
                bluez_set_le_discovery(true);
            }
        }
        ControllerAction::StopLeScan => {
            if scanning.swap(false, Ordering::Relaxed) {
                bluez_set_le_discovery(false);
            }
        }
        ControllerAction::ConnectLe { handle, addr_le, addr_type } => {
            let c_ctrl = Arc::clone(ctrl);
            let c_writer = Arc::clone(writer);
            let c_socks = Arc::clone(active_socks);
            let _ = thread::Builder::new().name(format!("ble-l2cap-{handle:04x}")).spawn(move || {
                let alt = match addr_type {
                    BleAddrType::Public => BleAddrType::Random,
                    BleAddrType::Random => BleAddrType::Public,
                };
                let conn = L2capAttSocket::connect(addr_le, addr_type, Duration::from_secs(6))
                    .or_else(|_| L2capAttSocket::connect(addr_le, alt, Duration::from_secs(4)));
                match conn {
                    Ok(sock) => {
                        let sock = Arc::new(sock);
                        if let Ok(mut map) = c_socks.lock() {
                            map.insert(handle, Arc::clone(&sock));
                        }
                        let ev =
                            c_ctrl.lock().ok().map(|mut g| g.on_le_connect_result(handle, addr_le, addr_type, true));
                        if let Some(ev) = ev
                            && write_packets(&c_writer, &[ev]).is_err()
                        {
                            sock.shutdown_both();
                            return;
                        }
                        // Pump incoming ATT notifications/responses from the peripheral back to Android.
                        loop {
                            match sock.recv_pdu(Duration::from_millis(500)) {
                                Ok(Some(pdu)) if pdu.is_empty() => break,
                                Ok(Some(pdu)) => {
                                    let frags = VirtualBleController::encode_incoming_att_pdu(handle, &pdu);
                                    if write_packets(&c_writer, &frags).is_err() {
                                        break;
                                    }
                                }
                                Ok(None) => {
                                    let still_open = c_socks.lock().is_ok_and(|m| m.contains_key(&handle));
                                    if !still_open {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        if let Ok(mut map) = c_socks.lock() {
                            map.remove(&handle);
                        }
                        if let Ok(mut g) = c_ctrl.lock()
                            && let Some(ev) = g.on_le_disconnected(handle, HCI_ERR_REMOTE_USER_TERMINATED)
                        {
                            let _ = write_packets(&c_writer, &[ev]);
                        }
                    }
                    Err(_) => {
                        if let Ok(mut g) = c_ctrl.lock() {
                            let ev = g.on_le_connect_result(handle, addr_le, addr_type, false);
                            let _ = write_packets(&c_writer, &[ev]);
                        }
                    }
                }
            });
        }
        ControllerAction::DisconnectLe { handle } => {
            if let Ok(mut map) = active_socks.lock()
                && let Some(sock) = map.remove(&handle)
            {
                sock.shutdown_both();
            }
        }
        ControllerAction::SendAttPdu { handle, pdu } => {
            let sock = active_socks.lock().ok().and_then(|m| m.get(&handle).cloned());
            if let Some(sock) = sock
                && sock.send_pdu(&pdu).is_err()
            {
                sock.shutdown_both();
            }
        }
    }
}

/// Resolve the Waydroid container-visible BLE HCI Unix socket path (`<waydroid_data>/neodesk-ble/hci.sock`),
/// which Waydroid automatically bind-mounts at `/data/neodesk-ble/hci.sock` inside the Android container.
#[must_use]
pub fn waydroid_socket_path() -> Option<PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| {
        std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".local/share"))
    })?;
    Some(data_home.join("waydroid/data/neodesk-ble/hci.sock"))
}

fn bind_unix_socket_0600(socket_path: &Path) -> Result<UnixListener, String> {
    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("mkdir {}: {err}", parent.display()))?;
        if parent.file_name().and_then(|n| n.to_str()) == Some("neodesk-ble") {
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let _ = fs::remove_file(socket_path);
    let listener = UnixListener::bind(socket_path)
        .map_err(|err| format!("bind BLE HCI socket {}: {err}", socket_path.display()))?;
    let _ = fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600));
    Ok(listener)
}

fn accept_loop(listener: &UnixListener, bd_addr: [u8; 6]) {
    for incoming in listener.incoming() {
        let Ok(stream) = incoming else {
            continue;
        };
        let _ = thread::Builder::new().name("neodesk-ble-client".to_owned()).spawn(move || {
            let _ = serve_hci_client(stream, bd_addr);
        });
    }
}

/// Run the NeoDesk BLE 5.2 Virtual HCI Unix socket bridge daemon until stopped.
///
/// When invoked on the default `$XDG_RUNTIME_DIR` socket, also mirrors an owner-only (`0600`)
/// socket inside `<waydroid_data>/neodesk-ble/hci.sock` (visible inside Android as
/// `/data/neodesk-ble/hci.sock`) as soon as Waydroid's userdata directory exists.
///
/// # Errors
/// Returns an error if creating parent directories or binding the primary Unix socket fails.
pub fn run_ble_bridge(socket_path: &Path) -> Result<(), String> {
    let listener = bind_unix_socket_0600(socket_path)?;
    let bd_addr = read_host_bd_addr_le();

    if socket_path == default_socket_path()
        && let Some(wd_sock) = waydroid_socket_path()
        && wd_sock != socket_path
    {
        let _ = thread::Builder::new().name("neodesk-ble-waydroid".to_owned()).spawn(move || {
            let Some(wd_data_root) = wd_sock.parent().and_then(Path::parent) else {
                return;
            };
            while !wd_data_root.is_dir() {
                thread::sleep(Duration::from_secs(5));
            }
            if let Ok(wd_listener) = bind_unix_socket_0600(&wd_sock) {
                accept_loop(&wd_listener, bd_addr);
            }
        });
    }

    accept_loop(&listener, bd_addr);
    Ok(())
}

/// Handle to a running cancellable BLE HCI bridge (for tests & embedded callers).
pub struct RunningBleBridge {
    /// Bound Unix socket path.
    pub socket_path: PathBuf,
    /// Cooperative stop flag.
    pub stop: Arc<AtomicBool>,
    /// Background accept-loop handle.
    pub handle: thread::JoinHandle<()>,
}

/// Start a cancellable BLE HCI Unix socket bridge for integration tests.
///
/// # Errors
/// Returns an error if binding the Unix socket fails.
pub fn spawn_cancellable_ble_bridge(socket_path: PathBuf) -> Result<RunningBleBridge, String> {
    let _ = fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)
        .map_err(|err| format!("bind test BLE HCI socket {}: {err}", socket_path.display()))?;
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true).map_err(|err| format!("set_nonblocking: {err}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let bd_addr = read_host_bd_addr_le();
    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    thread::spawn(move || {
                        let _ = serve_hci_client(stream, bd_addr);
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });
    Ok(RunningBleBridge { socket_path, stop, handle })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_h4_ble_bridge_completes_android13_hci_handshake_end_to_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sock_path = tmp.path().join("ble-hci.sock");
        let bridge = spawn_cancellable_ble_bridge(sock_path.clone()).expect("spawn ble bridge");

        let mut client = UnixStream::connect(&sock_path).expect("connect to ble bridge");
        client.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");

        // Send HCI_Reset + Read_Local_Version + Read_BD_ADDR + LE_Read_Buffer_Size + LE_Read_Max_Data_Length.
        let opcodes = [0x0C03_u16, 0x1001, 0x1009, 0x2002, 0x202F];
        for opcode in opcodes {
            let cmd = H4Packet::Command { opcode, params: vec![] };
            client.write_all(&cmd.encode()).expect("write cmd");
            let mut buf = [0_u8; 64];
            let n = client.read(&mut buf).expect("read event");
            let (ev, _) = H4Packet::try_decode(&buf[..n]).expect("valid H4").expect("complete event");
            match ev {
                H4Packet::Event { code, params } => {
                    assert_eq!(code, 0x0E);
                    assert_eq!(u16::from_le_bytes([params[1], params[2]]), opcode);
                    assert_eq!(params[3], 0x00);
                }
                other => panic!("expected Command Complete for 0x{opcode:04x}, got {other:?}"),
            }
        }

        drop(client);
        bridge.stop.store(true, Ordering::Relaxed);
        let _ = bridge.handle.join();
    }
}
