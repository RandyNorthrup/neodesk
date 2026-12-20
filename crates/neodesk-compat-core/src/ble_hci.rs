// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Bluetooth 5.2 Virtual BLE HCI Controller & L2CAP ATT Multiplexer (`H139`).
//!
//! Zero `unsafe` code (`unsafe_code = "deny"`). Translates Android 13 Fluoride/Gabeldorsche
//! HCI H4 commands and ACL packets into host-safe actions (`StartLeScan`, `StopLeScan`,
//! `ConnectLe`, `DisconnectLe`, `SendAttPdu`) so Android apps inside Waydroid gain native BLE
//! discovery and direct Linux kernel L2CAP ATT (`CID=4`, `BT_SECURITY_LOW`, MTU `512`)
//! connections without claiming `HCI_CHANNEL_USER` or disturbing host Bluetooth audio/headsets.

use std::collections::HashMap;
use std::fmt::Write as _;

/// HCI H4 packet indicator: Command (Host -> Controller).
pub const H4_COMMAND: u8 = 0x01;
/// HCI H4 packet indicator: ACL Data (Bidirectional).
pub const H4_ACL: u8 = 0x02;
/// HCI H4 packet indicator: Synchronous / SCO Data.
pub const H4_SCO: u8 = 0x03;
/// HCI H4 packet indicator: Event (Controller -> Host).
pub const H4_EVENT: u8 = 0x04;
/// HCI H4 packet indicator: ISO Data.
pub const H4_ISO: u8 = 0x05;

/// L2CAP Fixed Channel ID for Attribute Protocol (ATT / GATT).
pub const L2CAP_CID_ATT: u16 = 0x0004;
/// L2CAP Fixed Channel ID for LE Signaling.
pub const L2CAP_CID_LE_SIG: u16 = 0x0005;
/// L2CAP Fixed Channel ID for Security Manager Protocol (SMP).
pub const L2CAP_CID_SMP: u16 = 0x0006;

/// Maximum LE ACL data fragment length advertised by the virtual controller (BT 5.2 DLE).
pub const LE_ACL_DATA_PACKET_LEN: u16 = 251;
/// Number of LE ACL data buffers advertised by the virtual controller.
pub const LE_ACL_NUM_PACKETS: u8 = 8;
/// Maximum BR/EDR ACL data packet length advertised to Android init checks.
pub const BR_ACL_DATA_PACKET_LEN: u16 = 1021;
/// Number of BR/EDR ACL data buffers advertised.
pub const BR_ACL_NUM_PACKETS: u16 = 8;

/// HCI status code: Success.
pub const HCI_SUCCESS: u8 = 0x00;
/// HCI status code: Unknown HCI Command.
pub const HCI_ERR_UNKNOWN_COMMAND: u8 = 0x01;
/// HCI status code: Unknown Connection Identifier.
pub const HCI_ERR_UNKNOWN_CONNECTION: u8 = 0x02;
/// HCI status code: Connection Timeout / Failed to Establish.
pub const HCI_ERR_CONN_FAILED: u8 = 0x3E;
/// HCI status code: Remote User Terminated Connection.
pub const HCI_ERR_REMOTE_USER_TERMINATED: u8 = 0x13;
/// HCI status code: Connection Terminated By Local Host.
pub const HCI_ERR_LOCAL_HOST_TERMINATED: u8 = 0x16;

/// Default locally administered virtual Bluetooth device address (little-endian wire order).
pub const DEFAULT_BD_ADDR_LE: [u8; 6] = [0x45, 0x4C, 0x42, 0x44, 0x4E, 0x02];

const FIRST_CONN_HANDLE: u16 = 0x0040;
const MAX_CONNS: usize = 16;

/// BLE peer address type (Bluetooth Core Spec Vol 4, Part E).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BleAddrType {
    /// Public Device Address (`0x00`, Linux `BDADDR_LE_PUBLIC = 1`).
    Public,
    /// Random Device Address (`0x01`, Linux `BDADDR_LE_RANDOM = 2`).
    Random,
}

impl BleAddrType {
    /// Convert from HCI LE address type byte (`0x00` / `0x02` = Public, `0x01` / `0x03` = Random).
    #[must_use]
    pub const fn from_hci(value: u8) -> Self {
        match value & 0x01 {
            0 => Self::Public,
            _ => Self::Random,
        }
    }

    /// Convert to HCI LE address type byte (`0x00` Public, `0x01` Random).
    #[must_use]
    pub const fn to_hci(self) -> u8 {
        match self {
            Self::Public => 0x00,
            Self::Random => 0x01,
        }
    }

    /// Convert to Linux `sockaddr_l2.l2_bdaddr_type` (`1` = `BDADDR_LE_PUBLIC`, `2` = `BDADDR_LE_RANDOM`).
    #[must_use]
    pub const fn to_linux_l2cap(self) -> u8 {
        match self {
            Self::Public => 1,
            Self::Random => 2,
        }
    }

    /// Parse BlueZ `AddressType` property string (`"public"` or `"random"`).
    #[must_use]
    pub fn from_bluez(text: &str) -> Self {
        if text.eq_ignore_ascii_case("random") { Self::Random } else { Self::Public }
    }
}

/// Parse a colon-separated Bluetooth MAC string (`"C0:FF:EE:00:12:34"`) into HCI little-endian wire bytes
/// (`[0x34, 0x12, 0x00, 0xEE, 0xFF, 0xC0]`).
#[must_use]
pub fn parse_bd_addr_le(mac: &str) -> Option<[u8; 6]> {
    let mut octets = [0_u8; 6];
    let parts: Vec<&str> = mac.trim().split(':').collect();
    if parts.len() != 6 {
        return None;
    }
    for (idx, part) in parts.iter().enumerate() {
        if part.len() != 2 {
            return None;
        }
        octets[5 - idx] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(octets)
}

/// Format HCI little-endian wire bytes (`[0x34, 0x12, 0x00, 0xEE, 0xFF, 0xC0]`) as `"C0:FF:EE:00:12:34"`.
#[must_use]
pub fn format_bd_addr_le(addr_le: [u8; 6]) -> String {
    let mut out = String::with_capacity(17);
    for (i, byte) in addr_le.iter().rev().enumerate() {
        if i > 0 {
            out.push(':');
        }
        let _ = write!(out, "{byte:02X}");
    }
    out
}

/// Decoded HCI H4 packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum H4Packet {
    /// HCI Command (`0x01`, opcode, parameters).
    Command {
        /// 16-bit HCI opcode (`OGF << 10 | OCF`).
        opcode: u16,
        /// Command parameter bytes (`0..=255`).
        params: Vec<u8>,
    },
    /// HCI ACL Data (`0x02`).
    Acl {
        /// 12-bit connection handle.
        handle: u16,
        /// 2-bit Packet Boundary flag (`0` = first non-flushable, `1` = continuation, `2` = first auto-flushable).
        pb_flag: u8,
        /// 2-bit Broadcast flag.
        bc_flag: u8,
        /// ACL payload bytes.
        payload: Vec<u8>,
    },
    /// HCI Event (`0x04`).
    Event {
        /// 8-bit event code.
        code: u8,
        /// Event parameter bytes (`0..=255`).
        params: Vec<u8>,
    },
    /// Unhandled SCO (`0x03`) or ISO (`0x05`) frame.
    Other {
        /// H4 type indicator byte.
        kind: u8,
        /// Raw body following the type byte.
        raw: Vec<u8>,
    },
}

impl H4Packet {
    /// Encode this packet into raw HCI H4 wire bytes (starting with the 1-byte H4 indicator).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Command { opcode, params } => {
                let len = u8::try_from(params.len()).unwrap_or(u8::MAX);
                let mut out = Vec::with_capacity(4 + usize::from(len));
                out.push(H4_COMMAND);
                out.extend_from_slice(&opcode.to_le_bytes());
                out.push(len);
                out.extend_from_slice(&params[..usize::from(len)]);
                out
            }
            Self::Acl { handle, pb_flag, bc_flag, payload } => {
                let header_handle =
                    (handle & 0x0FFF) | ((u16::from(*pb_flag) & 0x03) << 12) | ((u16::from(*bc_flag) & 0x03) << 14);
                let len = u16::try_from(payload.len()).unwrap_or(u16::MAX);
                let mut out = Vec::with_capacity(5 + usize::from(len));
                out.push(H4_ACL);
                out.extend_from_slice(&header_handle.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(&payload[..usize::from(len)]);
                out
            }
            Self::Event { code, params } => {
                let len = u8::try_from(params.len()).unwrap_or(u8::MAX);
                let mut out = Vec::with_capacity(3 + usize::from(len));
                out.push(H4_EVENT);
                out.push(*code);
                out.push(len);
                out.extend_from_slice(&params[..usize::from(len)]);
                out
            }
            Self::Other { kind, raw } => {
                let mut out = Vec::with_capacity(1 + raw.len());
                out.push(*kind);
                out.extend_from_slice(raw);
                out
            }
        }
    }

    /// Try to parse one complete H4 packet from the front of `buf`.
    /// Returns `Ok(Some((packet, consumed_bytes)))`, `Ok(None)` if more bytes are needed,
    /// or `Err(reason)` if the H4 indicator byte is invalid.
    ///
    /// # Errors
    /// Returns an error string if the leading H4 indicator is not one of `0x01..=0x05`.
    pub fn try_decode(buf: &[u8]) -> Result<Option<(Self, usize)>, String> {
        let Some(&kind) = buf.first() else {
            return Ok(None);
        };
        match kind {
            H4_COMMAND => {
                if buf.len() < 4 {
                    return Ok(None);
                }
                let opcode = u16::from_le_bytes([buf[1], buf[2]]);
                let plen = usize::from(buf[3]);
                let total = 4 + plen;
                if buf.len() < total {
                    return Ok(None);
                }
                Ok(Some((Self::Command { opcode, params: buf[4..total].to_vec() }, total)))
            }
            H4_ACL => {
                if buf.len() < 5 {
                    return Ok(None);
                }
                let raw_handle = u16::from_le_bytes([buf[1], buf[2]]);
                let plen = usize::from(u16::from_le_bytes([buf[3], buf[4]]));
                let total = 5 + plen;
                if buf.len() < total {
                    return Ok(None);
                }
                let handle = raw_handle & 0x0FFF;
                let pb_flag = ((raw_handle >> 12) & 0x03) as u8;
                let bc_flag = ((raw_handle >> 14) & 0x03) as u8;
                Ok(Some((Self::Acl { handle, pb_flag, bc_flag, payload: buf[5..total].to_vec() }, total)))
            }
            H4_SCO => {
                if buf.len() < 4 {
                    return Ok(None);
                }
                let plen = usize::from(buf[3]);
                let total = 4 + plen;
                if buf.len() < total {
                    return Ok(None);
                }
                Ok(Some((Self::Other { kind, raw: buf[1..total].to_vec() }, total)))
            }
            H4_EVENT => {
                if buf.len() < 3 {
                    return Ok(None);
                }
                let code = buf[1];
                let plen = usize::from(buf[2]);
                let total = 3 + plen;
                if buf.len() < total {
                    return Ok(None);
                }
                Ok(Some((Self::Event { code, params: buf[3..total].to_vec() }, total)))
            }
            H4_ISO => {
                if buf.len() < 5 {
                    return Ok(None);
                }
                let plen = usize::from(u16::from_le_bytes([buf[3], buf[4]]) & 0x3FFF);
                let total = 5 + plen;
                if buf.len() < total {
                    return Ok(None);
                }
                Ok(Some((Self::Other { kind, raw: buf[1..total].to_vec() }, total)))
            }
            other => Err(format!("unknown HCI H4 packet indicator 0x{other:02x}")),
        }
    }
}

/// Discovered host BLE peripheral advertisement metadata (sourced from BlueZ `org.bluez.Device1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BleDeviceAd {
    /// Peer address in HCI little-endian wire order.
    pub addr_le: [u8; 6],
    /// Public or random BLE address type.
    pub addr_type: BleAddrType,
    /// Optional human-readable local name (`Name` / `Alias`).
    pub name: Option<String>,
    /// Signal strength in dBm (clamped to `-127..=20`).
    pub rssi: i8,
    /// Advertised service UUID strings (standard 128-bit or 16-bit hex).
    pub uuids: Vec<String>,
    /// Manufacturer-specific data payloads (`(company_id, payload)`).
    pub manufacturer_data: Vec<(u16, Vec<u8>)>,
    /// 16-bit service data payloads (`(uuid16, payload)`).
    pub service_data_16: Vec<(u16, Vec<u8>)>,
}

/// Extract a Bluetooth SIG 16-bit UUID from a canonical UUID string if it uses the base UUID
/// (`0000xxxx-0000-1000-8000-00805f9b34fb`) or a 4-hex-digit short form (`xxxx`).
#[must_use]
pub fn parse_uuid16(uuid: &str) -> Option<u16> {
    let s = uuid.trim();
    if s.len() == 4 {
        return u16::from_str_radix(s, 16).ok();
    }
    if s.len() == 36
        && s.as_bytes().get(0..4).is_some_and(|p| p == b"0000")
        && s[8..].eq_ignore_ascii_case("-0000-1000-8000-00805f9b34fb")
    {
        return u16::from_str_radix(&s[4..8], 16).ok();
    }
    None
}

/// Parse a canonical 128-bit UUID string into Bluetooth little-endian wire order (16 bytes).
#[must_use]
pub fn parse_uuid128_le(uuid: &str) -> Option<[u8; 16]> {
    let hex: String = uuid.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0_u8; 16];
    for i in 0..16 {
        out[15 - i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Encode BLE Advertising Data (AD) structures within `max_len` bytes (`31` for legacy, `229` for extended).
#[must_use]
pub fn encode_ad_payload(ad: &BleDeviceAd, max_len: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(max_len.min(64));

    let push_struct = |buf: &mut Vec<u8>, ad_type: u8, value: &[u8]| {
        if value.is_empty() || value.len() > 253 {
            return;
        }
        let needed = 2 + value.len();
        if buf.len() + needed <= max_len {
            #[allow(clippy::cast_possible_truncation)] // guarded by value.len() <= 253
            buf.push((1 + value.len()) as u8);
            buf.push(ad_type);
            buf.extend_from_slice(value);
        }
    };

    // 0x01 Flags: LE General Discoverable (0x02) + BR/EDR Not Supported (0x04) = 0x06
    push_struct(&mut data, 0x01, &[0x06]);

    // 0x09 Complete Local Name (or 0x08 Shortened Local Name if truncated to fit legacy 31-byte AD)
    if let Some(name) = ad.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        let bytes = name.as_bytes();
        if data.len() + 2 + bytes.len() <= max_len {
            push_struct(&mut data, 0x09, bytes);
        } else if max_len > data.len() + 2 {
            let avail = max_len - data.len() - 2;
            let mut end = avail.min(bytes.len());
            while end > 0 && !name.is_char_boundary(end) {
                end -= 1;
            }
            if end > 0 {
                push_struct(&mut data, 0x08, &bytes[..end]);
            }
        }
    }

    // 0x03 Complete List of 16-bit Service Class UUIDs
    let mut uuids16 = Vec::new();
    let mut uuids128 = Vec::new();
    for u in &ad.uuids {
        if let Some(u16_val) = parse_uuid16(u) {
            uuids16.extend_from_slice(&u16_val.to_le_bytes());
        } else if let Some(u128_le) = parse_uuid128_le(u) {
            uuids128.extend_from_slice(&u128_le);
        }
    }
    if !uuids16.is_empty() {
        let fit = ((max_len.saturating_sub(data.len() + 2)) / 2) * 2;
        if fit >= 2 {
            let ad_type = if fit >= uuids16.len() { 0x03 } else { 0x02 };
            push_struct(&mut data, ad_type, &uuids16[..fit.min(uuids16.len())]);
        }
    }
    if !uuids128.is_empty() {
        let fit = ((max_len.saturating_sub(data.len() + 2)) / 16) * 16;
        if fit >= 16 {
            let ad_type = if fit >= uuids128.len() { 0x07 } else { 0x06 };
            push_struct(&mut data, ad_type, &uuids128[..fit.min(uuids128.len())]);
        }
    }

    // 0x16 Service Data - 16-bit UUID
    for (uuid16, payload) in &ad.service_data_16 {
        let mut entry = Vec::with_capacity(2 + payload.len());
        entry.extend_from_slice(&uuid16.to_le_bytes());
        entry.extend_from_slice(payload);
        push_struct(&mut data, 0x16, &entry);
    }

    // 0xFF Manufacturer Specific Data
    for (company_id, payload) in &ad.manufacturer_data {
        let mut entry = Vec::with_capacity(2 + payload.len());
        entry.extend_from_slice(&company_id.to_le_bytes());
        entry.extend_from_slice(payload);
        push_struct(&mut data, 0xFF, &entry);
    }

    data
}

/// Host-side actions requested by [`VirtualBleController`] when Android issues HCI commands/ACL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerAction {
    /// Start shared passive/LE discovery via host BlueZ D-Bus.
    StartLeScan,
    /// Stop LE discovery when Android disables scanning or resets.
    StopLeScan,
    /// Open a direct Linux kernel L2CAP ATT (`CID=4`, `BT_SECURITY_LOW`) connection to a peer.
    ConnectLe {
        /// Assigned HCI connection handle (`0x0040..`).
        handle: u16,
        /// Peer `BD_ADDR` in HCI little-endian wire order.
        addr_le: [u8; 6],
        /// Peer BLE address type (Public or Random).
        addr_type: BleAddrType,
    },
    /// Close an active direct L2CAP ATT connection.
    DisconnectLe {
        /// Active HCI connection handle.
        handle: u16,
    },
    /// Transmit a complete reassembled ATT PDU on an active L2CAP ATT connection.
    SendAttPdu {
        /// Active HCI connection handle.
        handle: u16,
        /// Complete ATT PDU bytes.
        pdu: Vec<u8>,
    },
}

/// Output produced by handling a single incoming HCI packet.
#[derive(Debug, Default)]
pub struct ControllerOutput {
    /// HCI H4 Events / ACL packets to write immediately back to the Android client.
    pub responses: Vec<H4Packet>,
    /// Host-side BlueZ / kernel L2CAP actions to execute asynchronously.
    pub actions: Vec<ControllerAction>,
}

#[derive(Debug, Default)]
struct L2capReassembler {
    expected_len: usize,
    cid: u16,
    buf: Vec<u8>,
}

impl L2capReassembler {
    fn feed(&mut self, pb_flag: u8, payload: &[u8]) -> Option<(u16, Vec<u8>)> {
        if pb_flag == 0x00 || pb_flag == 0x02 {
            // Start of a new L2CAP SDU: 4-byte header [length: u16 LE, cid: u16 LE].
            self.buf.clear();
            self.expected_len = 0;
            self.cid = 0;
            if payload.len() < 4 {
                return None;
            }
            self.expected_len = usize::from(u16::from_le_bytes([payload[0], payload[1]]));
            self.cid = u16::from_le_bytes([payload[2], payload[3]]);
            self.buf.extend_from_slice(&payload[4..]);
        } else if pb_flag == 0x01 {
            // Continuation fragment.
            if self.expected_len == 0 {
                return None;
            }
            self.buf.extend_from_slice(payload);
        } else {
            return None;
        }

        if self.buf.len() >= self.expected_len {
            let cid = self.cid;
            let mut sdu = std::mem::take(&mut self.buf);
            sdu.truncate(self.expected_len);
            self.expected_len = 0;
            self.cid = 0;
            Some((cid, sdu))
        } else {
            None
        }
    }
}

#[derive(Debug)]
struct ActiveConn {
    addr_le: [u8; 6],
    addr_type: BleAddrType,
    reassembler: L2capReassembler,
}

/// Pure-Rust Bluetooth 5.2 Virtual BLE HCI Controller state machine.
pub struct VirtualBleController {
    bd_addr_le: [u8; 6],
    le_event_mask: u64,
    legacy_scan_enabled: bool,
    extended_scan_enabled: bool,
    next_handle: u16,
    conns: HashMap<u16, ActiveConn>,
    pending_connect: Option<(u16, [u8; 6], BleAddrType)>,
    rand_counter: u64,
}

impl VirtualBleController {
    /// Create a new virtual BLE 5.2 HCI controller using `bd_addr_le` (little-endian wire order).
    #[must_use]
    pub fn new(bd_addr_le: [u8; 6]) -> Self {
        Self {
            bd_addr_le,
            le_event_mask: 0x0000_0000_0000_001F,
            legacy_scan_enabled: false,
            extended_scan_enabled: false,
            next_handle: FIRST_CONN_HANDLE,
            conns: HashMap::new(),
            pending_connect: None,
            rand_counter: 0x4E45_4F44_4553_4B01,
        }
    }

    /// Whether either legacy or extended LE scanning is currently enabled by the Android host stack.
    #[must_use]
    pub const fn is_scanning(&self) -> bool {
        self.legacy_scan_enabled || self.extended_scan_enabled
    }

    /// Whether extended LE scanning (`0x2042`) is currently active.
    #[must_use]
    pub const fn is_extended_scanning(&self) -> bool {
        self.extended_scan_enabled
    }

    /// Look up `(addr_le, addr_type)` for an active connection handle.
    #[must_use]
    pub fn connection_peer(&self, handle: u16) -> Option<([u8; 6], BleAddrType)> {
        self.conns.get(&handle).map(|c| (c.addr_le, c.addr_type))
    }

    /// Build a Command Complete (`0x0E`) HCI Event.
    #[must_use]
    pub fn cmd_complete(opcode: u16, return_params: &[u8]) -> H4Packet {
        let mut params = Vec::with_capacity(3 + return_params.len());
        params.push(1); // Num_HCI_Command_Packets
        params.extend_from_slice(&opcode.to_le_bytes());
        params.extend_from_slice(return_params);
        H4Packet::Event { code: 0x0E, params }
    }

    /// Build a Command Status (`0x0F`) HCI Event.
    #[must_use]
    pub fn cmd_status(status: u8, opcode: u16) -> H4Packet {
        let mut params = Vec::with_capacity(4);
        params.push(status);
        params.push(1); // Num_HCI_Command_Packets
        params.extend_from_slice(&opcode.to_le_bytes());
        H4Packet::Event { code: 0x0F, params }
    }

    /// Build a Number of Completed Packets (`0x13`) HCI Event.
    #[must_use]
    pub fn num_completed_packets(handle: u16, count: u16) -> H4Packet {
        let mut params = Vec::with_capacity(5);
        params.push(1); // Num_Handles
        params.extend_from_slice(&handle.to_le_bytes());
        params.extend_from_slice(&count.to_le_bytes());
        H4Packet::Event { code: 0x13, params }
    }

    /// Build a Disconnection Complete (`0x05`) HCI Event.
    #[must_use]
    pub fn disconnection_complete(handle: u16, reason: u8) -> H4Packet {
        let mut params = Vec::with_capacity(4);
        params.push(HCI_SUCCESS);
        params.extend_from_slice(&handle.to_le_bytes());
        params.push(reason);
        H4Packet::Event { code: 0x05, params }
    }

    /// Build an HCI LE Advertising Report (`0x3E/0x02`) or LE Extended Advertising Report (`0x3E/0x0D`)
    /// matching the currently active scan mode.
    #[must_use]
    pub fn build_advertising_report(&self, ad: &BleDeviceAd) -> Option<H4Packet> {
        if self.extended_scan_enabled {
            let data = encode_ad_payload(ad, 229);
            let mut params = Vec::with_capacity(26 + data.len());
            params.push(0x0D); // LE Extended Advertising Report subevent
            params.push(1); // Num_Reports
            // Event_Type: connectable (0x01) | scannable (0x02) | legacy (0x10) = 0x0013
            params.extend_from_slice(&0x0013_u16.to_le_bytes());
            params.push(ad.addr_type.to_hci());
            params.extend_from_slice(&ad.addr_le);
            params.push(0x01); // Primary_PHY: LE 1M
            params.push(0x00); // Secondary_PHY: None
            params.push(0xFF); // Advertising_SID: None
            params.push(0x7F); // TX_Power: Not available
            params.push(ad.rssi.to_ne_bytes()[0]);
            params.extend_from_slice(&0_u16.to_le_bytes()); // Periodic_Advertising_Interval
            params.push(0x00); // Direct_Address_Type
            params.extend_from_slice(&[0_u8; 6]); // Direct_Address
            #[allow(clippy::cast_possible_truncation)] // <= 229
            params.push(data.len() as u8);
            params.extend_from_slice(&data);
            Some(H4Packet::Event { code: 0x3E, params })
        } else if self.legacy_scan_enabled {
            let data = encode_ad_payload(ad, 31);
            let mut params = Vec::with_capacity(13 + data.len());
            params.push(0x02); // LE Advertising Report subevent
            params.push(1); // Num_Reports
            params.push(0x00); // Event_Type: ADV_IND (connectable undirected)
            params.push(ad.addr_type.to_hci());
            params.extend_from_slice(&ad.addr_le);
            #[allow(clippy::cast_possible_truncation)] // <= 31
            params.push(data.len() as u8);
            params.extend_from_slice(&data);
            params.push(ad.rssi.to_ne_bytes()[0]);
            Some(H4Packet::Event { code: 0x3E, params })
        } else {
            None
        }
    }

    /// Notify the controller that an asynchronous host `ConnectLe` attempt finished.
    /// Returns the HCI `LE Connection Complete` (`0x3E/0x01`) or `LE Enhanced Connection Complete` (`0x3E/0x0A`)
    /// event to send back to Android.
    pub fn on_le_connect_result(
        &mut self,
        handle: u16,
        addr_le: [u8; 6],
        addr_type: BleAddrType,
        succeeded: bool,
    ) -> H4Packet {
        if self.pending_connect.is_some_and(|(h, _, _)| h == handle) {
            self.pending_connect = None;
        }
        let status = if succeeded {
            self.conns.insert(handle, ActiveConn { addr_le, addr_type, reassembler: L2capReassembler::default() });
            HCI_SUCCESS
        } else {
            HCI_ERR_CONN_FAILED
        };
        self.build_connection_complete(status, handle, addr_le, addr_type)
    }

    /// Notify the controller that a remote BLE peripheral closed its L2CAP ATT link.
    pub fn on_le_disconnected(&mut self, handle: u16, reason: u8) -> Option<H4Packet> {
        self.conns.remove(&handle).map(|_| Self::disconnection_complete(handle, reason))
    }

    /// Wrap an incoming ATT PDU from a Linux kernel L2CAP socket into one or more HCI ACL packets
    /// (`<= LE_ACL_DATA_PACKET_LEN` bytes each) for Android's Fluoride/GD stack.
    #[must_use]
    pub fn encode_incoming_att_pdu(handle: u16, att_pdu: &[u8]) -> Vec<H4Packet> {
        Self::encode_incoming_l2cap_sdu(handle, L2CAP_CID_ATT, att_pdu)
    }

    /// Wrap an incoming L2CAP SDU for `cid` into properly framed HCI ACL fragments (`PB=0x02` then `PB=0x01`).
    #[must_use]
    pub fn encode_incoming_l2cap_sdu(handle: u16, cid: u16, sdu: &[u8]) -> Vec<H4Packet> {
        let len = u16::try_from(sdu.len()).unwrap_or(u16::MAX);
        let mut frame = Vec::with_capacity(4 + usize::from(len));
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&cid.to_le_bytes());
        frame.extend_from_slice(&sdu[..usize::from(len)]);

        let mtu = usize::from(LE_ACL_DATA_PACKET_LEN);
        let mut packets = Vec::with_capacity(frame.len().div_ceil(mtu));
        for (idx, chunk) in frame.chunks(mtu).enumerate() {
            let pb_flag = if idx == 0 { 0x02 } else { 0x01 };
            packets.push(H4Packet::Acl { handle, pb_flag, bc_flag: 0x00, payload: chunk.to_vec() });
        }
        packets
    }

    fn build_connection_complete(&self, status: u8, handle: u16, addr_le: [u8; 6], addr_type: BleAddrType) -> H4Packet {
        // Bit 9 (0x0200) of LE Event Mask selects LE Enhanced Connection Complete (0x0A).
        let enhanced = (self.le_event_mask & (1 << 9)) != 0;
        if enhanced {
            let mut params = Vec::with_capacity(31);
            params.push(0x0A); // LE Enhanced Connection Complete
            params.push(status);
            params.extend_from_slice(&handle.to_le_bytes());
            params.push(0x00); // Role: Central
            params.push(addr_type.to_hci());
            params.extend_from_slice(&addr_le);
            params.extend_from_slice(&[0_u8; 6]); // Local RPA
            params.extend_from_slice(&[0_u8; 6]); // Peer RPA
            params.extend_from_slice(&24_u16.to_le_bytes()); // Conn_Interval: 30 ms
            params.extend_from_slice(&0_u16.to_le_bytes()); // Peripheral_Latency
            params.extend_from_slice(&500_u16.to_le_bytes()); // Supervision_Timeout: 5000 ms
            params.push(0x00); // Central_Clock_Accuracy
            H4Packet::Event { code: 0x3E, params }
        } else {
            let mut params = Vec::with_capacity(19);
            params.push(0x01); // LE Connection Complete
            params.push(status);
            params.extend_from_slice(&handle.to_le_bytes());
            params.push(0x00); // Role: Central
            params.push(addr_type.to_hci());
            params.extend_from_slice(&addr_le);
            params.extend_from_slice(&24_u16.to_le_bytes());
            params.extend_from_slice(&0_u16.to_le_bytes());
            params.extend_from_slice(&500_u16.to_le_bytes());
            params.push(0x00);
            H4Packet::Event { code: 0x3E, params }
        }
    }

    fn alloc_handle(&mut self) -> Option<u16> {
        if self.conns.len() >= MAX_CONNS {
            return None;
        }
        for _ in 0..64 {
            let h = self.next_handle;
            self.next_handle =
                if self.next_handle >= FIRST_CONN_HANDLE + 63 { FIRST_CONN_HANDLE } else { self.next_handle + 1 };
            if !self.conns.contains_key(&h) && self.pending_connect.is_none_or(|(ph, _, _)| ph != h) {
                return Some(h);
            }
        }
        None
    }

    /// Process one incoming HCI H4 packet from the Android Bluetooth stack.
    pub fn handle_packet(&mut self, packet: &H4Packet) -> ControllerOutput {
        let mut out = ControllerOutput::default();
        match packet {
            H4Packet::Command { opcode, params } => self.handle_command(*opcode, params, &mut out),
            H4Packet::Acl { handle, pb_flag, payload, .. } => self.handle_acl(*handle, *pb_flag, payload, &mut out),
            _ => {}
        }
        out
    }

    fn handle_acl(&mut self, handle: u16, pb_flag: u8, payload: &[u8], out: &mut ControllerOutput) {
        // Always acknowledge ACL buffer credit so Android never blocks TX.
        out.responses.push(Self::num_completed_packets(handle, 1));
        let Some(conn) = self.conns.get_mut(&handle) else {
            return;
        };
        let Some((cid, sdu)) = conn.reassembler.feed(pb_flag, payload) else {
            return;
        };
        match cid {
            L2CAP_CID_ATT => {
                out.actions.push(ControllerAction::SendAttPdu { handle, pdu: sdu });
            }
            L2CAP_CID_LE_SIG => {
                // Handle LE Signaling Connection Parameter Update Request (0x12) -> Response Accepted (0x13).
                if sdu.len() >= 4 && sdu[0] == 0x12 {
                    let identifier = sdu[1];
                    let resp = [0x13, identifier, 0x02, 0x00, 0x00, 0x00];
                    out.responses.extend(Self::encode_incoming_l2cap_sdu(handle, L2CAP_CID_LE_SIG, &resp));
                }
            }
            // If an app explicitly initiates SMP pairing over an unbonded direct ATT bridge,
            // answer cleanly with SMP Pairing Failed (0x05, Reason = Pairing Not Supported 0x05).
            L2CAP_CID_SMP if sdu.first().copied() == Some(0x01) => {
                let resp = [0x05_u8, 0x05_u8];
                out.responses.extend(Self::encode_incoming_l2cap_sdu(handle, L2CAP_CID_SMP, &resp));
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_lines)] // flat Bluetooth Core Spec opcode dispatch table
    fn handle_command(&mut self, opcode: u16, params: &[u8], out: &mut ControllerOutput) {
        match opcode {
            // HCI_Reset
            0x0C03 => {
                let was_scanning = self.is_scanning();
                self.legacy_scan_enabled = false;
                self.extended_scan_enabled = false;
                self.pending_connect = None;
                for handle in self.conns.drain().map(|(h, _)| h) {
                    out.actions.push(ControllerAction::DisconnectLe { handle });
                }
                if was_scanning {
                    out.actions.push(ControllerAction::StopLeScan);
                }
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS]));
            }
            // Read_Local_Version_Information (Bluetooth 5.2 = 0x0B)
            0x1001 => {
                out.responses.push(Self::cmd_complete(
                    opcode,
                    &[
                        HCI_SUCCESS,
                        0x0B, // HCI Version 5.2
                        0x01,
                        0x00, // HCI Subversion
                        0x0B, // LMP Version 5.2
                        0xFF,
                        0xFF, // Manufacturer (Internal / Virtual)
                        0x01,
                        0x00, // LMP Subversion
                    ],
                ));
            }
            // Read_Local_Supported_Commands (64-byte mask)
            0x1002 => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&supported_commands_mask());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // Read_Local_Supported_Features (Page 0)
            0x1003 => {
                // Bit 38: LE Supported (Controller), Bit 49: Simultaneous LE & BR/EDR,
                // Bit 51: Extended Inquiry Response, Bit 63: Extended Features.
                let features: u64 = (1 << 38) | (1 << 49) | (1 << 51) | (1 << 63);
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&features.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // Read_Local_Extended_Features
            0x1004 => {
                let page = params.first().copied().unwrap_or(0);
                let features: u64 = match page {
                    0 => (1 << 38) | (1 << 49) | (1 << 51) | (1 << 63),
                    1 => 0x0000_0000_0000_0003, // SSP + LE Supported (Host)
                    _ => 0,
                };
                let mut ret = vec![HCI_SUCCESS, page, 2];
                ret.extend_from_slice(&features.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // Read_Buffer_Size
            0x1005 => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&BR_ACL_DATA_PACKET_LEN.to_le_bytes());
                ret.push(255); // SCO packet length
                ret.extend_from_slice(&BR_ACL_NUM_PACKETS.to_le_bytes());
                ret.extend_from_slice(&4_u16.to_le_bytes()); // Num SCO packets
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // Read_BD_ADDR
            0x1009 => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&self.bd_addr_le);
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // Read_Local_Name
            0x0C14 => {
                let mut ret = vec![0_u8; 249];
                ret[0] = HCI_SUCCESS;
                let name = b"NeoDesk Android BLE";
                ret[1..=name.len()].copy_from_slice(name);
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // Read_Class_of_Device
            0x0C23 => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 0x0C, 0x02, 0x5A]));
            }
            // Read_Inquiry_Mode / Read_Inquiry_Response_TX_Power / Read_Default_Erroneous_Data_Reporting /
            // LE_Read_Advertising_Channel_TX_Power
            0x0C44 | 0x0C58 | 0x0C5A | 0x2007 => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 0x00]));
            }
            // Read_Page_Timeout
            0x0C17 => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 0x00, 0x20]));
            }
            // Disconnect
            0x0406 => {
                let handle = if params.len() >= 2 { u16::from_le_bytes([params[0], params[1]]) & 0x0FFF } else { 0 };
                if self.conns.remove(&handle).is_some() {
                    out.responses.push(Self::cmd_status(HCI_SUCCESS, opcode));
                    out.actions.push(ControllerAction::DisconnectLe { handle });
                    out.responses.push(Self::disconnection_complete(handle, HCI_ERR_LOCAL_HOST_TERMINATED));
                } else {
                    out.responses.push(Self::cmd_status(HCI_ERR_UNKNOWN_CONNECTION, opcode));
                }
            }
            // Read_Remote_Version_Information
            0x041D => {
                let handle = if params.len() >= 2 { u16::from_le_bytes([params[0], params[1]]) & 0x0FFF } else { 0 };
                out.responses.push(Self::cmd_status(HCI_SUCCESS, opcode));
                let mut ev = Vec::with_capacity(8);
                ev.push(HCI_SUCCESS);
                ev.extend_from_slice(&handle.to_le_bytes());
                ev.push(0x0B); // BT 5.2
                ev.extend_from_slice(&0xFFFF_u16.to_le_bytes());
                ev.extend_from_slice(&0x0001_u16.to_le_bytes());
                out.responses.push(H4Packet::Event { code: 0x0C, params: ev });
            }
            // LE_Set_Event_Mask
            0x2001 => {
                if params.len() >= 8 {
                    let mut raw = [0_u8; 8];
                    raw.copy_from_slice(&params[..8]);
                    self.le_event_mask = u64::from_le_bytes(raw);
                }
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS]));
            }
            // LE_Read_Buffer_Size [v1]
            0x2002 => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ret.push(LE_ACL_NUM_PACKETS);
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_Buffer_Size [v2]
            0x2060 => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ret.push(LE_ACL_NUM_PACKETS);
                ret.extend_from_slice(&0_u16.to_le_bytes()); // ISO packet length
                ret.push(0); // ISO num packets
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_Local_Supported_Features
            0x2003 => {
                // Bit 0: LE Encryption, Bit 5: LE Data Packet Length Extension,
                // Bit 8: LE 2M PHY, Bit 12: LE Extended Advertising.
                let le_features: u64 = (1 << 0) | (1 << 5) | (1 << 8) | (1 << 12);
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&le_features.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Set_Scan_Enable (legacy)
            0x200C => {
                let enable = params.first().copied().unwrap_or(0) != 0;
                let before = self.is_scanning();
                self.legacy_scan_enabled = enable;
                let after = self.is_scanning();
                if !before && after {
                    out.actions.push(ControllerAction::StartLeScan);
                } else if before && !after {
                    out.actions.push(ControllerAction::StopLeScan);
                }
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS]));
            }
            // LE_Set_Extended_Scan_Enable
            0x2042 => {
                let enable = params.first().copied().unwrap_or(0) != 0;
                let before = self.is_scanning();
                self.extended_scan_enabled = enable;
                let after = self.is_scanning();
                if !before && after {
                    out.actions.push(ControllerAction::StartLeScan);
                } else if before && !after {
                    out.actions.push(ControllerAction::StopLeScan);
                }
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS]));
            }
            // LE_Create_Connection (legacy)
            0x200D => {
                if params.len() < 13 {
                    out.responses.push(Self::cmd_status(0x12, opcode)); // Invalid HCI Command Parameters
                    return;
                }
                let addr_type = BleAddrType::from_hci(params[5]);
                let mut addr_le = [0_u8; 6];
                addr_le.copy_from_slice(&params[6..12]);
                self.start_le_connect(opcode, addr_le, addr_type, out);
            }
            // LE_Extended_Create_Connection
            0x2043 => {
                if params.len() < 10 {
                    out.responses.push(Self::cmd_status(0x12, opcode));
                    return;
                }
                let addr_type = BleAddrType::from_hci(params[2]);
                let mut addr_le = [0_u8; 6];
                addr_le.copy_from_slice(&params[3..9]);
                self.start_le_connect(opcode, addr_le, addr_type, out);
            }
            // LE_Create_Connection_Cancel
            0x200E => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS]));
                if let Some((handle, addr_le, addr_type)) = self.pending_connect.take() {
                    out.responses.push(self.build_connection_complete(0x02, handle, addr_le, addr_type));
                }
            }
            // LE_Read_Filter_Accept_List_Size
            0x200F => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 32]));
            }
            // LE_Read_Remote_Features
            0x2016 => {
                let handle = if params.len() >= 2 { u16::from_le_bytes([params[0], params[1]]) & 0x0FFF } else { 0 };
                out.responses.push(Self::cmd_status(HCI_SUCCESS, opcode));
                let mut ev = Vec::with_capacity(12);
                ev.push(0x04); // LE Read Remote Features Complete
                ev.push(HCI_SUCCESS);
                ev.extend_from_slice(&handle.to_le_bytes());
                let remote_features: u64 = (1 << 5) | (1 << 8); // DLE + 2M PHY
                ev.extend_from_slice(&remote_features.to_le_bytes());
                out.responses.push(H4Packet::Event { code: 0x3E, params: ev });
            }
            // LE_Rand (8 pseudo-random bytes; bridge replaces with OS CSPRNG if desired)
            0x2018 => {
                self.rand_counter =
                    self.rand_counter.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&self.rand_counter.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_Supported_States
            0x201C => {
                let states: u64 = 0x0000_03FF_FFFF_FFFF;
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&states.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Set_Data_Length
            0x2022 => {
                let handle = if params.len() >= 2 { u16::from_le_bytes([params[0], params[1]]) & 0x0FFF } else { 0 };
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&handle.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
                let mut ev = Vec::with_capacity(11);
                ev.push(0x07); // LE Data Length Change
                ev.extend_from_slice(&handle.to_le_bytes());
                ev.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ev.extend_from_slice(&2120_u16.to_le_bytes());
                ev.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ev.extend_from_slice(&2120_u16.to_le_bytes());
                out.responses.push(H4Packet::Event { code: 0x3E, params: ev });
            }
            // LE_Read_Suggested_Default_Data_Length
            0x2023 => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ret.extend_from_slice(&2120_u16.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_Resolving_List_Size
            0x202A => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 16]));
            }
            // LE_Read_Maximum_Data_Length
            0x202F => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ret.extend_from_slice(&2120_u16.to_le_bytes());
                ret.extend_from_slice(&LE_ACL_DATA_PACKET_LEN.to_le_bytes());
                ret.extend_from_slice(&2120_u16.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_PHY
            0x2030 => {
                let handle = if params.len() >= 2 { u16::from_le_bytes([params[0], params[1]]) & 0x0FFF } else { 0 };
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&handle.to_le_bytes());
                ret.push(0x01); // TX 1M
                ret.push(0x01); // RX 1M
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_Maximum_Advertising_Data_Length
            0x203A => {
                let mut ret = vec![HCI_SUCCESS];
                ret.extend_from_slice(&229_u16.to_le_bytes());
                out.responses.push(Self::cmd_complete(opcode, &ret));
            }
            // LE_Read_Number_of_Supported_Advertising_Sets
            0x203B => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 4]));
            }
            // LE_Read_Transmit_Power
            0x204B => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS, 0xEC, 0x04])); // -20..+4 dBm
            }
            // Standard configuration / write commands acknowledged cleanly with HCI_SUCCESS
            0x0C01 | 0x0C05 | 0x0C13 | 0x0C18 | 0x0C1A | 0x0C24 | 0x0C31 | 0x0C33 | 0x0C45 | 0x0C52 | 0x0C56
            | 0x0C63 | 0x0C6D | 0x0C79 | 0x2005 | 0x2006 | 0x2008 | 0x2009 | 0x200A | 0x200B | 0x2010 | 0x2011
            | 0x2012 | 0x2024 | 0x2027 | 0x2028 | 0x2029 | 0x202D | 0x202E | 0x2032 | 0x2036 | 0x2037 | 0x2038
            | 0x2039 | 0x203C | 0x203D | 0x2041 | 0x204E => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_SUCCESS]));
            }
            // LE_Connection_Update -> Command Status + LE Connection Update Complete
            0x2013 => {
                let handle = if params.len() >= 2 { u16::from_le_bytes([params[0], params[1]]) & 0x0FFF } else { 0 };
                out.responses.push(Self::cmd_status(HCI_SUCCESS, opcode));
                let mut ev = Vec::with_capacity(10);
                ev.push(0x03); // LE Connection Update Complete
                ev.push(HCI_SUCCESS);
                ev.extend_from_slice(&handle.to_le_bytes());
                ev.extend_from_slice(&24_u16.to_le_bytes());
                ev.extend_from_slice(&0_u16.to_le_bytes());
                ev.extend_from_slice(&500_u16.to_le_bytes());
                out.responses.push(H4Packet::Event { code: 0x3E, params: ev });
            }
            // Android Vendor LE_Get_Vendor_Capabilities (0xFD53) and any other vendor-specific (OGF 0x3F)
            // or unknown command -> clean Unknown Command so GD uses standard HCI and never stalls.
            _ => {
                out.responses.push(Self::cmd_complete(opcode, &[HCI_ERR_UNKNOWN_COMMAND]));
            }
        }
    }

    fn start_le_connect(&mut self, opcode: u16, addr_le: [u8; 6], addr_type: BleAddrType, out: &mut ControllerOutput) {
        let Some(handle) = self.alloc_handle() else {
            out.responses.push(Self::cmd_status(0x09, opcode)); // Connection Limit Exceeded
            return;
        };
        self.pending_connect = Some((handle, addr_le, addr_type));
        out.responses.push(Self::cmd_status(HCI_SUCCESS, opcode));
        out.actions.push(ControllerAction::ConnectLe { handle, addr_le, addr_type });
    }
}

/// Build the 64-byte `Read_Local_Supported_Commands` bitmask matching the commands implemented above.
#[must_use]
pub fn supported_commands_mask() -> [u8; 64] {
    let mut m = [0_u8; 64];
    m[0] = 0x20; // Disconnect
    m[2] = 0x80; // Read Remote Version Information
    m[5] = 0xC0; // Set Event Mask, Reset
    m[6] = 0x01; // Set Event Filter
    m[7] = 0x0C; // Write Local Name, Read Local Name
    m[8] = 0x03; // Read/Write Page Timeout
    m[10] = 0x60; // Set Controller To Host Flow Control, Host Buffer Size
    m[14] = 0xB8; // Read Local Version, Supported Commands, Supported Features, Extended Features, Buffer Size
    m[15] = 0x02; // Read BD_ADDR
    m[17] = 0x30; // Read/Write Inquiry Mode
    m[18] = 0x04; // Write Extended Inquiry Response
    m[22] = 0x04; // Write Simple Pairing Mode
    m[24] = 0x60; // Write LE Host Support
    m[25] = 0xF7; // LE Set Event Mask, Read Buffer Size, Read Local Supported Features, Set Random Addr, Scan Params/Enable
    m[26] = 0xFF; // LE Create Connection, Cancel, Filter Accept List, Conn Update
    m[27] = 0xCF; // LE Read Remote Features, Rand
    m[28] = 0x02; // LE Read Supported States
    m[32] = 0x04; // Write Secure Connections Host Support
    m[33] = 0xF0; // LE Set Data Length, Suggested Default Data Length
    m[34] = 0xFE; // LE Resolving List
    m[35] = 0xF7; // LE Read Max Data Length, Read/Set PHY, Extended Advertising
    m[36] = 0xFF; // LE Extended Scan Params/Enable, Extended Create Connection
    m[37] = 0xFF; // LE Read Max Adv Data Len, Num Adv Sets, Ext Scan Params/Enable, Ext Create Connection
    m[38] = 0x03; // LE Read Transmit Power, Read RF Path Compensation
    m[41] = 0x20; // LE Read Buffer Size v2
    m
}

/// Build an ATT Exchange MTU Request (`0x02`) for `client_rx_mtu` (e.g. `512`).
#[must_use]
pub fn att_exchange_mtu_req(client_rx_mtu: u16) -> Vec<u8> {
    let mut pdu = Vec::with_capacity(3);
    pdu.push(0x02);
    pdu.extend_from_slice(&client_rx_mtu.to_le_bytes());
    pdu
}

/// Parse an ATT Exchange MTU Response (`0x03`), returning the server's MTU.
#[must_use]
pub fn parse_att_exchange_mtu_rsp(pdu: &[u8]) -> Option<u16> {
    if pdu.len() >= 3 && pdu[0] == 0x03 { Some(u16::from_le_bytes([pdu[1], pdu[2]])) } else { None }
}

/// Build an ATT Read By Group Type Request (`0x10`) to discover Primary Services (`0x2800`).
#[must_use]
pub fn att_discover_primary_services_req(start_handle: u16, end_handle: u16) -> Vec<u8> {
    let mut pdu = Vec::with_capacity(7);
    pdu.push(0x10);
    pdu.extend_from_slice(&start_handle.to_le_bytes());
    pdu.extend_from_slice(&end_handle.to_le_bytes());
    pdu.extend_from_slice(&0x2800_u16.to_le_bytes());
    pdu
}

/// A single discovered GATT Primary Service from ATT `0x11` Read By Group Type Response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredService {
    /// Service starting attribute handle.
    pub start_handle: u16,
    /// Service ending group handle.
    pub end_handle: u16,
    /// Formatted 16-bit (`"0xFFF0"`) or 128-bit canonical UUID string.
    pub uuid: String,
}

/// Parse an ATT Read By Group Type Response (`0x11`) into discovered primary services.
#[must_use]
pub fn parse_att_primary_services_rsp(pdu: &[u8]) -> Vec<DiscoveredService> {
    if pdu.len() < 2 || pdu[0] != 0x11 {
        return Vec::new();
    }
    let entry_len = usize::from(pdu[1]);
    if entry_len != 6 && entry_len != 20 {
        return Vec::new();
    }
    let mut services = Vec::new();
    for chunk in pdu[2..].chunks_exact(entry_len) {
        let start_handle = u16::from_le_bytes([chunk[0], chunk[1]]);
        let end_handle = u16::from_le_bytes([chunk[2], chunk[3]]);
        let uuid = if entry_len == 6 {
            let u16_val = u16::from_le_bytes([chunk[4], chunk[5]]);
            format!("0x{u16_val:04X}")
        } else {
            format_uuid128_le(&chunk[4..20])
        };
        services.push(DiscoveredService { start_handle, end_handle, uuid });
    }
    services
}

fn format_uuid128_le(bytes: &[u8]) -> String {
    let mut rev = [0_u8; 16];
    for (i, b) in bytes.iter().take(16).enumerate() {
        rev[15 - i] = *b;
    }
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        rev[0],
        rev[1],
        rev[2],
        rev[3],
        rev[4],
        rev[5],
        rev[6],
        rev[7],
        rev[8],
        rev[9],
        rev[10],
        rev[11],
        rev[12],
        rev[13],
        rev[14],
        rev[15]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bd_addr_round_trip_uses_little_endian_wire_order() {
        let le = parse_bd_addr_le("C0:FF:EE:00:12:34").expect("valid MAC");
        assert_eq!(le, [0x34, 0x12, 0x00, 0xEE, 0xFF, 0xC0]);
        assert_eq!(format_bd_addr_le(le), "C0:FF:EE:00:12:34");
        assert!(parse_bd_addr_le("not-a-mac").is_none());
    }

    #[test]
    fn h4_command_event_and_acl_encode_decode_round_trip() {
        let packets = [
            H4Packet::Command { opcode: 0x0C03, params: vec![] },
            H4Packet::Command { opcode: 0x200C, params: vec![1, 0] },
            H4Packet::Event { code: 0x0E, params: vec![1, 0x03, 0x0C, 0x00] },
            H4Packet::Acl { handle: 0x0040, pb_flag: 0x02, bc_flag: 0x00, payload: vec![3, 0, 4, 0, 2, 0, 2] },
        ];
        let mut wire = Vec::new();
        for pkt in &packets {
            wire.extend_from_slice(&pkt.encode());
        }
        let mut pos = 0;
        let mut decoded = Vec::new();
        while pos < wire.len() {
            let (pkt, consumed) = H4Packet::try_decode(&wire[pos..]).expect("valid H4").expect("complete");
            decoded.push(pkt);
            pos += consumed;
        }
        assert_eq!(decoded, packets);
        assert!(H4Packet::try_decode(&[0x99, 0x00]).is_err());

        // SCO (0x03), ISO (0x05), and partial/truncated buffers across all H4 packet types
        assert_eq!(H4Packet::try_decode(&[]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_COMMAND, 0x03]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_ACL, 0x40, 0x00]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_ACL, 0x40, 0x00, 0x05, 0x00, 1]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_SCO, 0x01]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_SCO, 0x01, 0x00, 0x04, 1]).unwrap(), None);
        let (sco, sco_len) = H4Packet::try_decode(&[H4_SCO, 0x01, 0x00, 0x02, 0xAA, 0xBB]).unwrap().unwrap();
        assert_eq!(sco_len, 6);
        assert_eq!(sco.encode(), vec![H4_SCO, 0x01, 0x00, 0x02, 0xAA, 0xBB]);
        assert_eq!(H4Packet::try_decode(&[H4_EVENT, 0x0E]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_EVENT, 0x0E, 0x04, 1]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_ISO, 0x01, 0x00]).unwrap(), None);
        assert_eq!(H4Packet::try_decode(&[H4_ISO, 0x01, 0x00, 0x04, 0x00, 1]).unwrap(), None);
        let (iso, iso_len) = H4Packet::try_decode(&[H4_ISO, 0x01, 0x00, 0x01, 0x00, 0xCC]).unwrap().unwrap();
        assert_eq!(iso_len, 6);
        assert_eq!(iso.encode(), vec![H4_ISO, 0x01, 0x00, 0x01, 0x00, 0xCC]);

        // UUID16 short form, UUID128 error, and shortened local name AD truncation
        assert_eq!(parse_uuid16("180F"), Some(0x180F));
        assert_eq!(parse_uuid16("not-uuid"), None);
        assert_eq!(parse_uuid128_le("short"), None);
        let long_ad = BleDeviceAd {
            addr_le: [1, 2, 3, 4, 5, 6],
            addr_type: BleAddrType::Public,
            name: Some("VeryLongBluetoothPeripheralDeviceNameExceeding31Bytes".into()),
            rssi: -50,
            uuids: vec!["180F".into(), "12345678-1234-1234-1234-123456789abc".into()],
            manufacturer_data: vec![(0x004C, vec![1, 2])],
            service_data_16: vec![(0x180F, vec![80])],
        };
        let short_pkt = encode_ad_payload(&long_ad, 31);
        assert!(short_pkt.len() <= 31);
        assert!(short_pkt.contains(&0x08)); // Shortened Local Name
        let ext_pkt = encode_ad_payload(&long_ad, 229);
        assert!(ext_pkt.contains(&0x07)); // Complete 128-bit Service UUIDs
    }

    #[test]
    fn encodes_sofabaton_u3_advertising_data_for_legacy_and_extended_reports() {
        let ad = BleDeviceAd {
            addr_le: parse_bd_addr_le("C0:FF:EE:00:12:34").expect("mac"),
            addr_type: BleAddrType::Public,
            name: Some("SOFA_U3 568D".to_owned()),
            rssi: -48,
            uuids: vec![
                "00001812-0000-1000-8000-00805f9b34fb".to_owned(),
                "0000fff0-0000-1000-8000-00805f9b34fb".to_owned(),
            ],
            manufacturer_data: vec![(0x004C, vec![0x02, 0x15])],
            service_data_16: vec![],
        };
        let legacy = encode_ad_payload(&ad, 31);
        assert!(legacy.len() <= 31);
        assert!(legacy.windows(12).any(|w| w == b"SOFA_U3 568D"));
        assert!(legacy.windows(2).any(|w| w == [0xF0, 0xFF]));

        let mut ctrl = VirtualBleController::new(DEFAULT_BD_ADDR_LE);
        assert!(ctrl.build_advertising_report(&ad).is_none());

        // Enable extended scan (Android 13 GD default).
        let out = ctrl.handle_packet(&H4Packet::Command { opcode: 0x2042, params: vec![1, 0, 0, 0, 0, 0] });
        assert_eq!(out.actions, vec![ControllerAction::StartLeScan]);
        let ev = ctrl.build_advertising_report(&ad).expect("extended report");
        match ev {
            H4Packet::Event { code, params } => {
                assert_eq!(code, 0x3E);
                assert_eq!(params[0], 0x0D); // Extended Advertising Report
                assert_eq!(&params[5..11], &ad.addr_le);
            }
            other => panic!("expected Event, got {other:?}"),
        }
    }

    #[test]
    fn virtual_controller_completes_android13_init_connect_and_512b_att_round_trip() {
        let mut ctrl = VirtualBleController::new(DEFAULT_BD_ADDR_LE);

        // Android 13 Fluoride/GD initialization handshake.
        for opcode in [0x0C03_u16, 0x1001, 0x1002, 0x1003, 0x1005, 0x1009, 0x2002, 0x2003, 0x202F, 0x2060] {
            let out = ctrl.handle_packet(&H4Packet::Command { opcode, params: vec![] });
            assert_eq!(out.responses.len(), 1);
            match &out.responses[0] {
                H4Packet::Event { code, params } => {
                    assert_eq!(*code, 0x0E);
                    assert_eq!(u16::from_le_bytes([params[1], params[2]]), opcode);
                    assert_eq!(params[3], HCI_SUCCESS);
                }
                other => panic!("unexpected response for 0x{opcode:04x}: {other:?}"),
            }
        }

        // Set LE event mask enabling LE Enhanced Connection Complete (bit 9).
        let mask = 0x0000_0000_0000_03FF_u64.to_le_bytes().to_vec();
        let _ = ctrl.handle_packet(&H4Packet::Command { opcode: 0x2001, params: mask });

        // LE_Extended_Create_Connection to SOFA_U3.
        let peer_le = parse_bd_addr_le("C0:FF:EE:00:12:34").expect("mac");
        let mut params = vec![0x00, 0x01, 0x00]; // filter_policy, own_addr, peer_addr_type=public
        params.extend_from_slice(&peer_le);
        params.push(0x01); // initiating PHYs
        let out = ctrl.handle_packet(&H4Packet::Command { opcode: 0x2043, params });
        let handle = match &out.actions[0] {
            ControllerAction::ConnectLe { handle, addr_le, addr_type } => {
                assert_eq!(*addr_le, peer_le);
                assert_eq!(*addr_type, BleAddrType::Public);
                *handle
            }
            other => panic!("expected ConnectLe, got {other:?}"),
        };

        // Simulate successful direct kernel L2CAP ATT connect.
        let ev = ctrl.on_le_connect_result(handle, peer_le, BleAddrType::Public, true);
        match ev {
            H4Packet::Event { code, params } => {
                assert_eq!(code, 0x3E);
                assert_eq!(params[0], 0x0A); // LE Enhanced Connection Complete
                assert_eq!(params[1], HCI_SUCCESS);
                assert_eq!(u16::from_le_bytes([params[2], params[3]]), handle);
            }
            other => panic!("expected LE Enhanced Connection Complete, got {other:?}"),
        }

        // Fragment a 512-byte ATT Write Command across 3 ACL packets and verify exact reassembly.
        let mut big_att = vec![0x52_u8, 0x10, 0x00]; // ATT Write Command
        big_att.extend((0..509_u16).map(|i| (i & 0xFF) as u8));
        assert_eq!(big_att.len(), 512);
        let frags = VirtualBleController::encode_incoming_att_pdu(handle, &big_att);
        assert_eq!(frags.len(), 3); // (4 + 512) = 516 bytes -> 251 + 251 + 14

        let mut sent_pdus = Vec::new();
        for frag in &frags {
            let res = ctrl.handle_packet(frag);
            // Every ACL TX packet produces a Number of Completed Packets event.
            assert!(matches!(res.responses.first(), Some(H4Packet::Event { code: 0x13, .. })));
            for act in res.actions {
                if let ControllerAction::SendAttPdu { handle: h, pdu } = act {
                    assert_eq!(h, handle);
                    sent_pdus.push(pdu);
                }
            }
        }
        assert_eq!(sent_pdus, vec![big_att]);
    }

    #[test]
    fn parses_att_mtu_and_primary_services_responses() {
        let mtu_req = att_exchange_mtu_req(512);
        assert_eq!(mtu_req, vec![0x02, 0x00, 0x02]);
        assert_eq!(parse_att_exchange_mtu_rsp(&[0x03, 0x00, 0x02]), Some(512));

        let req = att_discover_primary_services_req(0x0001, 0xFFFF);
        assert_eq!(req, vec![0x10, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28]);

        // Two 16-bit services: 0x1812 (HOGP) and 0xFFF0 (SofaBaton vendor service).
        let rsp = [0x11, 0x06, 0x01, 0x00, 0x0F, 0x00, 0x12, 0x18, 0x10, 0x00, 0x18, 0x00, 0xF0, 0xFF];
        let services = parse_att_primary_services_rsp(&rsp);
        assert_eq!(
            services,
            vec![
                DiscoveredService { start_handle: 0x0001, end_handle: 0x000F, uuid: "0x1812".to_owned() },
                DiscoveredService { start_handle: 0x0010, end_handle: 0x0018, uuid: "0xFFF0".to_owned() },
            ]
        );

        // 128-bit UUID service discovery + invalid payloads
        let mut rsp128 = vec![0x11_u8, 20, 0x20, 0x00, 0x2F, 0x00];
        rsp128.extend_from_slice(&[
            0xFB, 0x34, 0x9B, 0x5F, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0x01, 0x18, 0x00, 0x00,
        ]);
        let s128 = parse_att_primary_services_rsp(&rsp128);
        assert_eq!(s128.len(), 1);
        assert_eq!(s128[0].uuid, "00001801-0000-1000-8000-00805f9b34fb");
        assert_eq!(parse_att_primary_services_rsp(&[0x11, 7, 0, 0]), Vec::new());
        assert_eq!(parse_att_exchange_mtu_rsp(&[0x01, 0x00]), None);
    }

    #[test]
    fn virtual_controller_handles_all_standard_le_commands_and_error_paths() {
        let mut ctrl = VirtualBleController::new(DEFAULT_BD_ADDR_LE);
        let mask = supported_commands_mask();
        assert_eq!(mask[0], 0x20);

        // Legacy scan enable -> report -> disable
        let on = ctrl.handle_packet(&H4Packet::Command { opcode: 0x200C, params: vec![1, 0] });
        assert_eq!(on.actions, vec![ControllerAction::StartLeScan]);
        let ad = BleDeviceAd {
            addr_le: [1, 2, 3, 4, 5, 6],
            addr_type: BleAddrType::Random,
            name: Some("Mouse".into()),
            rssi: -60,
            uuids: vec!["12345678-1234-1234-1234-123456789abc".into()],
            manufacturer_data: vec![],
            service_data_16: vec![(0x180F, vec![99])],
        };
        assert!(ctrl.build_advertising_report(&ad).is_some());
        let off = ctrl.handle_packet(&H4Packet::Command { opcode: 0x200C, params: vec![0, 0] });
        assert_eq!(off.actions, vec![ControllerAction::StopLeScan]);

        // Extended scan toggle off
        let _ = ctrl.handle_packet(&H4Packet::Command { opcode: 0x2042, params: vec![1, 0, 0, 0, 0, 0] });
        let ext_off = ctrl.handle_packet(&H4Packet::Command { opcode: 0x2042, params: vec![0, 0, 0, 0, 0, 0] });
        assert_eq!(ext_off.actions, vec![ControllerAction::StopLeScan]);

        // Invalid length LE_Create_Connection / LE_Extended_Create_Connection -> status 0x12
        let bad_c1 = ctrl.handle_packet(&H4Packet::Command { opcode: 0x200D, params: vec![0; 4] });
        assert!(matches!(&bad_c1.responses[0], H4Packet::Event { code: 0x0F, params } if params[0] == 0x12));
        let bad_c2 = ctrl.handle_packet(&H4Packet::Command { opcode: 0x2043, params: vec![0; 4] });
        assert!(matches!(&bad_c2.responses[0], H4Packet::Event { code: 0x0F, params } if params[0] == 0x12));

        // Legacy LE_Create_Connection + LE_Create_Connection_Cancel
        let mut cparams = vec![0_u8; 13];
        cparams[5] = 0x01;
        cparams[6..12].copy_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        let conn = ctrl.handle_packet(&H4Packet::Command { opcode: 0x200D, params: cparams });
        assert!(matches!(conn.actions.first(), Some(ControllerAction::ConnectLe { .. })));
        let cancel = ctrl.handle_packet(&H4Packet::Command { opcode: 0x200E, params: vec![] });
        assert_eq!(cancel.responses.len(), 2);

        // All remaining LE info, DLE, PHY, update, config, and vendor unknown opcodes
        for (opcode, params) in [
            (0x0406_u16, vec![0x40, 0x00, 0x13]),
            (0x041D, vec![0x40, 0x00]),
            (0x0C14, vec![]),
            (0x1004, vec![0x00]),
            (0x200F, vec![]),
            (0x2013, vec![0x40, 0x00]),
            (0x2016, vec![0x40, 0x00]),
            (0x2018, vec![]),
            (0x201C, vec![]),
            (0x2022, vec![0x40, 0x00]),
            (0x2023, vec![]),
            (0x202A, vec![]),
            (0x2030, vec![0x40, 0x00]),
            (0x203A, vec![]),
            (0x203B, vec![]),
            (0x204B, vec![]),
            (0x0C01, vec![0; 8]),
            (0x2005, vec![0; 6]),
            (0xFD53, vec![]), // vendor unknown -> HCI_ERR_UNKNOWN_COMMAND
        ] {
            let out = ctrl.handle_packet(&H4Packet::Command { opcode, params });
            assert!(!out.responses.is_empty(), "opcode 0x{opcode:04x} produced no response");
        }
    }
}
