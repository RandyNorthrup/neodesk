// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! IP addresses as Python's `ipaddress` reads and writes them (what the Network page validates typed addresses
//! with), and as glibc's `inet_ntop` writes them (what libnm hands NetworkManager and reads back).

use std::fmt::Write as _;

/// IPv4 or IPv6.
pub const IPV4: u8 = 4;
/// IPv6.
pub const IPV6: u8 = 6;
const IPV4_BITS: u32 = 32;
const IPV6_BITS: u32 = 128;
const HEXTETS: usize = 8;
const MAX_HEXTET_DIGITS: usize = 4;
const MAX_OCTET_DIGITS: usize = 3;
const MAX_OCTET: u32 = 255;
const MAX_IPV6_TEXT: usize = 45;
const MAX_IPV6_PARTS: usize = HEXTETS + 1;
const MIN_IPV6_PARTS: usize = 3;
const MAPPED_HIGH: u128 = 0xFFFF;
const MAPPED_WORD: u16 = 0xFFFF;
const EMBEDDED_AT: usize = 6;

/// An address (`IPv4Address` or `IPv6Address`, with its zone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ip {
    /// An IPv4 address.
    V4(u32),
    /// An IPv6 address and its zone (`%eth0`).
    V6(u128, Option<String>),
}

/// An address with its prefix (`IPv4Interface` or `IPv6Interface`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    /// The address.
    pub ip: Ip,
    /// The prefix length.
    pub prefix: u32,
}

fn dotted(value: u32) -> String {
    let [a, b, c, d] = value.to_be_bytes();
    format!("{a}.{b}.{c}.{d}")
}

fn words(value: u128) -> [u16; HEXTETS] {
    let mut out = [0_u16; HEXTETS];
    for (index, word) in out.iter_mut().enumerate() {
        *word = u16::try_from((value >> (16 * (HEXTETS - 1 - index))) & 0xFFFF).unwrap_or(0);
    }
    out
}

/// The longest run of zero words of at least two (the first of equals): (start, length).
fn longest_zeros(words: &[u16]) -> Option<(usize, usize)> {
    type Run = Option<(usize, usize)>;
    let (mut best, mut current): (Run, Run) = (None, None);
    for (index, word) in words.iter().enumerate() {
        if *word == 0 {
            let run = current.map_or((index, 1), |(start, length)| (start, length + 1));
            current = Some(run);
            if best.is_none_or(|(_, length)| run.1 > length) {
                best = Some(run);
            }
        } else {
            current = None;
        }
    }
    best.filter(|(_, length)| *length > 1)
}

/// Python's `_compress_hextets` joined: the longest zero run (of two or more) becomes `::`.
fn compressed(words: &[u16]) -> String {
    let parts: Vec<String> = words.iter().map(|w| format!("{w:x}")).collect();
    let Some((start, length)) = longest_zeros(words) else { return parts.join(":") };
    let head = parts[..start].join(":");
    let tail = parts[start + length..].join(":");
    format!("{head}::{tail}")
}

impl Ip {
    /// 4 or 6.
    #[must_use]
    pub fn version(&self) -> u8 {
        match self {
            Self::V4(_) => IPV4,
            Self::V6(..) => IPV6,
        }
    }

    /// The address without its zone (`IPv6Interface.ip`, built from the number alone).
    #[must_use]
    pub fn without_zone(&self) -> Self {
        match self {
            Self::V4(value) => Self::V4(*value),
            Self::V6(value, _) => Self::V6(*value, None),
        }
    }

    /// `str(address)` in Python: an IPv4-mapped address ends in its dotted IPv4 address.
    #[must_use]
    pub fn python(&self) -> String {
        match self {
            Self::V4(value) => dotted(*value),
            Self::V6(value, zone) => {
                let mut text = if value >> IPV4_BITS == MAPPED_HIGH {
                    let low = u32::try_from(value & u128::from(u32::MAX)).unwrap_or(0);
                    format!("{}:{}", compressed(&words(value >> IPV4_BITS)), dotted(low))
                } else {
                    compressed(&words(*value))
                };
                if let Some(zone) = zone {
                    let _ = write!(text, "%{zone}");
                }
                text
            }
        }
    }

    /// The address as glibc's `inet_ntop` writes it (libnm's canonical form); a zone is kept.
    #[must_use]
    pub fn ntop(&self) -> String {
        match self {
            Self::V4(value) => dotted(*value),
            Self::V6(value, zone) => {
                let mut text = ntop6(*value);
                if let Some(zone) = zone {
                    let _ = write!(text, "%{zone}");
                }
                text
            }
        }
    }
}

/// glibc's `inet_ntop6`.
fn ntop6(value: u128) -> String {
    let words = words(value);
    let best = longest_zeros(&words);
    let mut out = String::new();
    for (index, word) in words.iter().enumerate() {
        if let Some((start, length)) = best
            && index >= start
            && index < start + length
        {
            if index == start {
                out.push(':');
            }
            continue;
        }
        if index != 0 {
            out.push(':');
        }
        let embedded = best.is_some_and(|(start, length)| {
            start == 0 && (length == 6 || (length == 7 && words[7] != 1) || (length == 5 && words[5] == MAPPED_WORD))
        });
        if index == EMBEDDED_AT && embedded {
            out.push_str(&dotted(u32::try_from(value & u128::from(u32::MAX)).unwrap_or(0)));
            break;
        }
        let _ = write!(out, "{word:x}");
    }
    if best.is_some_and(|(start, length)| start + length == HEXTETS) {
        out.push(':');
    }
    out
}

impl Interface {
    /// `str(interface)` in Python: the address and `/prefix`.
    #[must_use]
    pub fn python(&self) -> String {
        format!("{}/{}", self.ip.python(), self.prefix)
    }
}

/// `IPv4Address._ip_int_from_string`.
fn parse_v4(text: &str) -> Option<u32> {
    let octets: Vec<&str> = text.split('.').collect();
    if text.is_empty() || octets.len() != 4 {
        return None;
    }
    let mut value = 0_u32;
    for octet in octets {
        if octet.is_empty() || !octet.bytes().all(|b| b.is_ascii_digit()) || octet.len() > MAX_OCTET_DIGITS {
            return None;
        }
        if octet != "0" && octet.starts_with('0') {
            return None;
        }
        let number: u32 = octet.parse().ok()?;
        if number > MAX_OCTET {
            return None;
        }
        value = (value << 8) | number;
    }
    Some(value)
}

/// `IPv6Address._parse_hextet`.
fn parse_hextet(text: &str) -> Option<u128> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_hexdigit()) || text.len() > MAX_HEXTET_DIGITS {
        return None;
    }
    u128::from_str_radix(text, 16).ok()
}

/// `IPv6Address._ip_int_from_string`.
fn parse_v6_number(text: &str) -> Option<u128> {
    if text.is_empty() || text.chars().count() > MAX_IPV6_TEXT {
        return None;
    }
    let mut parts: Vec<String> = text.splitn(MAX_IPV6_PARTS + 1, ':').map(str::to_owned).collect();
    if parts.len() < MIN_IPV6_PARTS {
        return None;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let embedded = parse_v4(&parts.pop().unwrap_or_default())?;
        parts.push(format!("{:x}", (embedded >> 16) & 0xFFFF));
        parts.push(format!("{:x}", embedded & 0xFFFF));
    }
    if parts.len() > MAX_IPV6_PARTS {
        return None;
    }
    let count = parts.len();
    let mut skip = None;
    for (index, part) in parts.iter().enumerate().take(count - 1).skip(1) {
        if part.is_empty() {
            if skip.is_some() {
                return None;
            }
            skip = Some(index);
        }
    }
    let (high, low, skipped) = if let Some(index) = skip {
        let (mut high, mut low) = (index, count - index - 1);
        if parts[0].is_empty() {
            high -= 1;
            if high != 0 {
                return None;
            }
        }
        if parts[count - 1].is_empty() {
            low -= 1;
            if low != 0 {
                return None;
            }
        }
        let skipped = HEXTETS.checked_sub(high + low).filter(|s| *s >= 1)?;
        (high, low, skipped)
    } else {
        if count != HEXTETS || parts[0].is_empty() || parts[count - 1].is_empty() {
            return None;
        }
        (count, 0, 0)
    };
    let mut value = 0_u128;
    for part in &parts[..high] {
        value = (value << 16) | parse_hextet(part)?;
    }
    value = value.checked_shl(u32::try_from(16 * skipped).ok()?).unwrap_or(0);
    for part in &parts[count - low..] {
        value = (value << 16) | parse_hextet(part)?;
    }
    Some(value)
}

/// `IPv6Address(text)`: an address with an optional zone.
fn parse_v6(text: &str) -> Option<Ip> {
    if text.contains('/') {
        return None;
    }
    let (address, zone) = match text.split_once('%') {
        None => (text, None),
        Some((address, zone)) if !zone.is_empty() && !zone.contains('%') => (address, Some(zone.to_owned())),
        Some(_) => return None,
    };
    Some(Ip::V6(parse_v6_number(address)?, zone))
}

/// `_prefix_from_prefix_string`: decimal digits only, at most `bits`.
fn prefix_number(text: &str, bits: u32) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = text.trim_start_matches('0');
    if digits.len() > 3 {
        return None;
    }
    let prefix: u32 = if digits.is_empty() { 0 } else { digits.parse().ok()? };
    (prefix <= bits).then_some(prefix)
}

/// `_prefix_from_ip_int`: the prefix of a netmask (ones then zeros), if it is one.
fn prefix_of_mask(mask: u32) -> Option<u32> {
    let trailing = if mask == 0 { IPV4_BITS } else { mask.trailing_zeros() };
    let prefix = IPV4_BITS - trailing;
    let leading = u64::from(mask) >> trailing;
    (leading == (1_u64 << prefix) - 1).then_some(prefix)
}

/// `IPv4Network._make_netmask` for a string: a prefix length, a netmask or a hostmask.
fn v4_prefix(text: &str) -> Option<u32> {
    if let Some(prefix) = prefix_number(text, IPV4_BITS) {
        return Some(prefix);
    }
    let mask = parse_v4(text)?;
    prefix_of_mask(mask).or_else(|| prefix_of_mask(!mask))
}

fn v4_interface(text: &str) -> Option<Interface> {
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() > 2 {
        return None;
    }
    let ip = parse_v4(parts[0])?;
    let prefix = match parts.get(1) {
        Some(mask) => v4_prefix(mask)?,
        None => IPV4_BITS,
    };
    Some(Interface { ip: Ip::V4(ip), prefix })
}

fn v6_interface(text: &str) -> Option<Interface> {
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() > 2 {
        return None;
    }
    let ip = parse_v6(parts[0])?;
    let prefix = match parts.get(1) {
        Some(mask) => prefix_number(mask, IPV6_BITS)?,
        None => IPV6_BITS,
    };
    Some(Interface { ip, prefix })
}

/// `ipaddress.ip_address(text)`.
///
/// # Errors
/// Python's `ValueError` message.
pub fn ip_address(text: &str) -> Result<Ip, String> {
    let v4 = if text.contains('/') { None } else { parse_v4(text).map(Ip::V4) };
    v4.or_else(|| parse_v6(text))
        .ok_or_else(|| format!("{} does not appear to be an IPv4 or IPv6 address", neodesk_core::pyrepr::string(text)))
}

/// `ipaddress.ip_interface(text)`.
///
/// # Errors
/// Python's `ValueError` message.
pub fn ip_interface(text: &str) -> Result<Interface, String> {
    v4_interface(text).or_else(|| v6_interface(text)).ok_or_else(|| {
        format!("{} does not appear to be an IPv4 or IPv6 interface", neodesk_core::pyrepr::string(text))
    })
}

/// An address NetworkManager sent, as libnm reads it back (`inet_ntop` of the parsed address; anything else as it
/// is).
#[must_use]
pub fn canonical(text: &str) -> String {
    match text.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => dotted(u32::from(v4)),
        Ok(std::net::IpAddr::V6(v6)) => ntop6(u128::from(v6)),
        Err(_) => text.to_owned(),
    }
}

/// Whether `text` is a plain address of `family` (no zone), as libnm's address checks accept it.
#[must_use]
pub fn is_plain(text: &str, family: u8) -> bool {
    match text.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(_)) => family == IPV4,
        Ok(std::net::IpAddr::V6(_)) => family == IPV6,
        Err(_) => false,
    }
}

/// An IPv4 address in NetworkManager's legacy `u32` (the address's bytes in memory order).
#[must_use]
pub fn from_legacy_v4(value: u32) -> String {
    dotted(u32::from_be_bytes(value.to_ne_bytes()))
}

/// An IPv6 address from its 16 bytes (None when it is not 16 bytes).
#[must_use]
pub fn from_bytes_v6(bytes: &[u8]) -> Option<String> {
    let array: [u8; 16] = bytes.try_into().ok()?;
    Some(ntop6(u128::from_be_bytes(array)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn python(text: &str) -> String {
        ip_address(text).map_or_else(|err| err, |ip| ip.python())
    }

    #[test]
    fn addresses_read_as_python_reads_them() {
        assert_eq!(python("192.168.1.1"), "192.168.1.1");
        assert_eq!(python("2001:0db8:0:0:0:0:0:1"), "2001:db8::1");
        assert_eq!(python("::ffff:1.2.3.4"), "::ffff:1.2.3.4");
        assert_eq!(python("::1.2.3.4"), "::102:304");
        assert_eq!(python("fe80::1%eth0"), "fe80::1%eth0");
        assert_eq!(python("1:0:0:2:0:0:0:3"), "1:0:0:2::3");
        assert_eq!(python("1:0:0:2:0:0:3:4"), "1::2:0:0:3:4");
        for bad in ["01.2.3.4", "1.2.3", "256.1.1.1", "1.2.3.4/24", "::1%", "1::2::3", ":1:2:3:4:5:6:7", "x"] {
            assert!(python(bad).ends_with("does not appear to be an IPv4 or IPv6 address"), "{bad}");
        }
    }

    #[test]
    fn interfaces_take_a_prefix_a_netmask_or_a_hostmask() {
        let prefix = |text: &str| ip_interface(text).map_or_else(|err| err, |i| i.python());
        assert_eq!(prefix("10.0.0.2/255.255.255.0"), "10.0.0.2/24");
        assert_eq!(prefix("10.0.0.2/0.0.0.255"), "10.0.0.2/24");
        assert_eq!(prefix("10.0.0.2/024"), "10.0.0.2/24");
        assert_eq!(prefix("10.0.0.2"), "10.0.0.2/32");
        assert_eq!(prefix("2001:db8::20/64"), "2001:db8::20/64");
        assert!(prefix("10.0.0.2/33").contains("interface"));
        assert!(prefix("2001:db8::/255.255.0.0").contains("interface"));
        assert!(prefix("10.0.0.2/255.0.255.0").contains("interface"));
    }

    #[test]
    fn libnm_writes_addresses_as_inet_ntop_does() {
        assert_eq!(canonical("::0102:0304"), "::1.2.3.4");
        assert_eq!(canonical("::ffff:102:304"), "::ffff:1.2.3.4");
        assert_eq!(canonical("2001:db8:0:0:1:0:0:1"), "2001:db8::1:0:0:1");
        assert_eq!(canonical("1::"), "1::");
        assert_eq!(canonical("::"), "::");
        assert_eq!(from_legacy_v4(u32::from_ne_bytes([192, 168, 1, 20])), "192.168.1.20");
    }
}
