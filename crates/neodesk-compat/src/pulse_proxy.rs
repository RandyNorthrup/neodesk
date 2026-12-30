// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Consent-gated `PulseAudio` wire-protocol filter proxy for sandboxed mobile apps (`#182`).
//!
//! Instead of bind-mounting raw host `pipewire-0` or `pulse/native` sockets into untrusted
//! Android sandboxes, the supervisor exposes a per-instance Unix socket (`0700` dir / `0600`
//! socket) backed by this proxy:
//!
//! - Strips `SHM` / `MEMFD` capability flags during `COMMAND_AUTH` and blocks `ENABLE_SRBCHANNEL`
//!   and `REGISTER_MEMFD_SHMID` so all control commands stay in-band where the filter enforces
//!   policy.
//! - Enforces a strict command allowlist: audio playback works out of the box, while sink-input
//!   inspection/volume/mute (`GET_SINK_INPUT_INFO`, `SET_SINK_INPUT_VOLUME`,
//!   `SET_SINK_INPUT_MUTE`) are strictly restricted to stream indices created on THIS connection
//!   so an Android app can never inspect or alter another desktop application's audio.
//! - Microphone capture (`COMMAND_CREATE_RECORD_STREAM`, source lookup/inspection) is rejected
//!   with `PA_ERR_ACCESS` (`1`) unless BOTH the APK declares `android.permission.RECORD_AUDIO`
//!   AND the user has explicitly granted `microphone` access in `grants/<pkg>.json`.
//! - Even with explicit microphone consent, the proxy resolves the host daemon's live source list
//!   (non-monitor physical capture sources only, where `monitor_of_sink == u32::MAX`) and verifies
//!   every index-based, name-based, `@DEFAULT_SOURCE@`, and implicit default-source capture
//!   request against that approved microphone set — blocking sink `.monitor` loopbacks regardless
//!   of whether requested by name, numeric index, or default source, and always rejecting
//!   `direct_on_input_idx != u32::MAX` playback-stream snooping.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use neodesk_core::paths::XdgDirs;

const PSTREAM_HEADER_LEN: usize = 20;
const PSTREAM_CONTROL_CHANNEL: u32 = u32::MAX;
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
const FLAG_SHM_MASK: u32 = 0xFF00_0000;
const PROTOCOL_VERSION_MASK: u32 = 0x0000_FFFF;
const PA_INVALID_INDEX: u32 = u32::MAX;
const META_QUERY_VERSION: u32 = 12;

const TAG_STRING: u8 = b't';
const TAG_STRING_NULL: u8 = b'N';
const TAG_U32: u8 = b'L';
const TAG_SAMPLE_SPEC: u8 = b'a';
const TAG_ARBITRARY: u8 = b'x';
const TAG_BOOLEAN_TRUE: u8 = b'1';
const TAG_BOOLEAN_FALSE: u8 = b'0';
const TAG_USEC: u8 = b'U';
const TAG_CHANNEL_MAP: u8 = b'm';
const TAG_CVOLUME: u8 = b'v';
const TAG_PROPLIST: u8 = b'P';

// Official PulseAudio / PipeWire `module-protocol-pulse/commands.h` command IDs.
const CMD_ERROR: u32 = 0;
const CMD_REPLY: u32 = 2;
const CMD_CREATE_PLAYBACK_STREAM: u32 = 3;
const CMD_DELETE_PLAYBACK_STREAM: u32 = 4;
const CMD_CREATE_RECORD_STREAM: u32 = 5;
const CMD_DELETE_RECORD_STREAM: u32 = 6;
const CMD_AUTH: u32 = 8;
const CMD_SET_CLIENT_NAME: u32 = 9;
const CMD_LOOKUP_SINK: u32 = 10;
const CMD_LOOKUP_SOURCE: u32 = 11;
const CMD_DRAIN_PLAYBACK_STREAM: u32 = 12;
const CMD_STAT: u32 = 13;
const CMD_GET_PLAYBACK_LATENCY: u32 = 14;
const CMD_GET_SERVER_INFO: u32 = 20;
const CMD_GET_SINK_INFO: u32 = 21;
const CMD_GET_SINK_INFO_LIST: u32 = 22;
const CMD_GET_SOURCE_INFO: u32 = 23;
const CMD_GET_SOURCE_INFO_LIST: u32 = 24;
const CMD_GET_SINK_INPUT_INFO: u32 = 29;
const CMD_SET_SINK_INPUT_VOLUME: u32 = 37;
const CMD_CORK_PLAYBACK_STREAM: u32 = 41;
const CMD_FLUSH_PLAYBACK_STREAM: u32 = 42;
const CMD_TRIGGER_PLAYBACK_STREAM: u32 = 43;
const CMD_SET_PLAYBACK_STREAM_NAME: u32 = 46;
const CMD_SET_RECORD_STREAM_NAME: u32 = 47;
const CMD_GET_RECORD_LATENCY: u32 = 57;
const CMD_CORK_RECORD_STREAM: u32 = 58;
const CMD_FLUSH_RECORD_STREAM: u32 = 59;
const CMD_PREBUF_PLAYBACK_STREAM: u32 = 60;
const CMD_SET_SINK_INPUT_MUTE: u32 = 69;
const CMD_SET_PLAYBACK_STREAM_BUFFER_ATTR: u32 = 72;
const CMD_SET_RECORD_STREAM_BUFFER_ATTR: u32 = 73;
const CMD_UPDATE_PLAYBACK_STREAM_SAMPLE_RATE: u32 = 74;
const CMD_UPDATE_RECORD_STREAM_SAMPLE_RATE: u32 = 75;
const CMD_UPDATE_RECORD_STREAM_PROPLIST: u32 = 80;
const CMD_UPDATE_PLAYBACK_STREAM_PROPLIST: u32 = 81;
const CMD_UPDATE_CLIENT_PROPLIST: u32 = 82;
const CMD_REMOVE_RECORD_STREAM_PROPLIST: u32 = 83;
const CMD_REMOVE_PLAYBACK_STREAM_PROPLIST: u32 = 84;
const CMD_REMOVE_CLIENT_PROPLIST: u32 = 85;
const CMD_ENABLE_SRBCHANNEL: u32 = 99;

const PA_ERR_ACCESS: u32 = 1;
const NO_PENDING_AUTH_TAG: u32 = u32::MAX;

/// Running consent-gated `PulseAudio` filter proxy for one sandboxed mobile app launch.
pub(crate) struct PulseAudioProxySession {
    dir: PathBuf,
    socket_path: PathBuf,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl PulseAudioProxySession {
    /// Path of the private filtered Unix socket to bind-mount into `{sandbox_runtime}/pulse/native`.
    #[must_use]
    pub(crate) fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

impl Drop for PulseAudioProxySession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Start a per-instance consent-gated `PulseAudio` filter proxy if the host exposes `pulse/native`.
pub(crate) fn start_pulse_audio_proxy(
    dirs: &XdgDirs,
    instance_id: &str,
    allow_microphone: bool,
) -> Option<PulseAudioProxySession> {
    let rt = dirs.runtime_dir.as_deref()?;
    let host_pulse = rt.join("pulse/native");
    if !host_pulse.exists() {
        return None;
    }
    let dir = rt.join(format!("neodesk-android-pa-{instance_id}"));
    start_pulse_audio_proxy_at(&dir, host_pulse, allow_microphone).ok()
}

pub(crate) fn start_pulse_audio_proxy_at(
    dir: &Path,
    host_pulse: PathBuf,
    allow_microphone: bool,
) -> io::Result<PulseAudioProxySession> {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir)?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    let socket_path = dir.join("native");
    let listener = UnixListener::bind(&socket_path)?;
    let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true)?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let accept_thread = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((client_stream, _)) => {
                    let _ = client_stream.set_nonblocking(false);
                    let upstream_path = host_pulse.clone();
                    thread::spawn(move || {
                        let _ = handle_pulse_client(client_stream, &upstream_path, allow_microphone);
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
    });

    Ok(PulseAudioProxySession { dir: dir.to_path_buf(), socket_path, stop, accept_thread: Some(accept_thread) })
}

/// Set of host capture sources confirmed NOT to be sink `.monitor` loopbacks.
#[derive(Debug, Default, Clone)]
struct ApprovedMicSources {
    indices: HashSet<u32>,
    names: HashSet<String>,
    default_source_approved: bool,
}

impl ApprovedMicSources {
    /// Authorize a `(source_index, source_name)` selector against the approved microphone set.
    #[must_use]
    fn allows_selector(&self, source_index: u32, source_name: Option<&str>) -> bool {
        if source_index != PA_INVALID_INDEX && source_name.is_some() {
            return false;
        }
        if source_index != PA_INVALID_INDEX {
            return self.indices.contains(&source_index);
        }
        if let Some(name) = source_name {
            if name.is_empty() || name == "@DEFAULT_SOURCE@" {
                return self.default_source_approved;
            }
            return self.names.contains(name);
        }
        self.default_source_approved
    }

    /// Query the live host `PulseAudio` / `PipeWire` daemon at protocol v12 to discover which
    /// sources are genuine physical/non-monitor inputs (`monitor_of_sink == PA_INVALID_INDEX`).
    /// Fails closed (returns an empty set) on any transport or parse error.
    fn query_host(host_pulse: &Path) -> Self {
        Self::try_query_host(host_pulse).unwrap_or_default()
    }

    fn try_query_host(host_pulse: &Path) -> io::Result<Self> {
        let mut s = UnixStream::connect(host_pulse)?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.set_write_timeout(Some(Duration::from_secs(2)))?;

        // 1. Authenticate at protocol version 12 (compact, fixed-field source info records).
        let mut auth_body = Vec::with_capacity(10 + 5 + 5 + 256);
        put_u32(&mut auth_body, CMD_AUTH);
        put_u32(&mut auth_body, 1);
        put_u32(&mut auth_body, META_QUERY_VERSION);
        auth_body.push(TAG_ARBITRARY);
        auth_body.extend_from_slice(&256_u32.to_be_bytes());
        auth_body.extend_from_slice(&[0_u8; 256]);
        send_control(&mut s, &auth_body)?;
        let _ = recv_reply_for_tag(&mut s, 1)?;

        // 2. Query default source name via `COMMAND_GET_SERVER_INFO`.
        let mut srv_body = Vec::with_capacity(10);
        put_u32(&mut srv_body, CMD_GET_SERVER_INFO);
        put_u32(&mut srv_body, 2);
        send_control(&mut s, &srv_body)?;
        let srv_reply = recv_reply_for_tag(&mut s, 2)?;
        let default_source = parse_server_info_default_source(&srv_reply).unwrap_or_default();

        // 3. Query all sources via `COMMAND_GET_SOURCE_INFO_LIST` (v12 layout).
        let mut list_body = Vec::with_capacity(10);
        put_u32(&mut list_body, CMD_GET_SOURCE_INFO_LIST);
        put_u32(&mut list_body, 3);
        send_control(&mut s, &list_body)?;
        let list_reply = recv_reply_for_tag(&mut s, 3)?;

        Ok(parse_v12_source_list(&list_reply, &default_source))
    }
}

enum TagString<'a> {
    Null,
    Value(&'a str),
}

impl<'a> TagString<'a> {
    const fn into_opt(self) -> Option<&'a str> {
        match self {
            Self::Null => None,
            Self::Value(s) => Some(s),
        }
    }
}

/// Minimal bounds-checked `PulseAudio` tagstruct reader.
struct TagReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> TagReader<'a> {
    const fn new(buf: &'a [u8], pos: usize) -> Self {
        Self { buf, pos }
    }

    const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn take_byte(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn take_bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u32(&mut self) -> Option<u32> {
        if self.take_byte()? != TAG_U32 {
            return None;
        }
        let b = self.take_bytes(4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_bool(&mut self) -> Option<bool> {
        match self.take_byte()? {
            TAG_BOOLEAN_TRUE => Some(true),
            TAG_BOOLEAN_FALSE => Some(false),
            _ => None,
        }
    }

    fn read_string_opt(&mut self) -> Option<TagString<'a>> {
        match self.take_byte()? {
            TAG_STRING_NULL => Some(TagString::Null),
            TAG_STRING => {
                let rel_end = self.buf[self.pos..].iter().position(|&b| b == 0)?;
                let raw = &self.buf[self.pos..self.pos + rel_end];
                self.pos += rel_end + 1;
                Some(TagString::Value(std::str::from_utf8(raw).ok()?))
            }
            _ => None,
        }
    }

    fn skip_sample_spec(&mut self) -> Option<()> {
        if self.take_byte()? != TAG_SAMPLE_SPEC {
            return None;
        }
        let _ = self.take_bytes(6)?;
        Some(())
    }

    fn skip_channel_map(&mut self) -> Option<()> {
        if self.take_byte()? != TAG_CHANNEL_MAP {
            return None;
        }
        let ch = usize::from(self.take_byte()?);
        let _ = self.take_bytes(ch)?;
        Some(())
    }

    fn skip_cvolume(&mut self) -> Option<()> {
        if self.take_byte()? != TAG_CVOLUME {
            return None;
        }
        let ch = usize::from(self.take_byte()?);
        let _ = self.take_bytes(ch.checked_mul(4)?)?;
        Some(())
    }

    fn skip_usec(&mut self) -> Option<()> {
        if self.take_byte()? != TAG_USEC {
            return None;
        }
        let _ = self.take_bytes(8)?;
        Some(())
    }

    fn skip_proplist(&mut self) -> Option<()> {
        if self.take_byte()? != TAG_PROPLIST {
            return None;
        }
        loop {
            match self.read_string_opt()? {
                TagString::Null => return Some(()),
                TagString::Value(_key) => {
                    let _val_len = self.read_u32()?;
                    if self.take_byte()? != TAG_ARBITRARY {
                        return None;
                    }
                    let b = self.take_bytes(4)?;
                    let arb_len = usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok()?;
                    let _ = self.take_bytes(arb_len)?;
                }
            }
        }
    }
}

fn parse_server_info_default_source(reply: &[u8]) -> Option<String> {
    let mut r = TagReader::new(reply, 10);
    let _server = r.read_string_opt()?;
    let _ver = r.read_string_opt()?;
    let _user = r.read_string_opt()?;
    let _host = r.read_string_opt()?;
    r.skip_sample_spec()?;
    let _default_sink = r.read_string_opt()?;
    let default_source = r.read_string_opt()?.into_opt().unwrap_or_default();
    Some(default_source.to_owned())
}

fn parse_v12_source_list(reply: &[u8], default_source: &str) -> ApprovedMicSources {
    let mut approved = ApprovedMicSources::default();
    let mut r = TagReader::new(reply, 10);
    while r.remaining() > 0 {
        let Some(index) = r.read_u32() else { break };
        let Some(name_opt) = r.read_string_opt().map(TagString::into_opt) else { break };
        let Some(_desc) = r.read_string_opt() else { break };
        if r.skip_sample_spec().is_none() || r.skip_channel_map().is_none() {
            break;
        }
        if r.read_u32().is_none() || r.skip_cvolume().is_none() || r.read_bool().is_none() {
            break;
        }
        let Some(monitor_of_sink) = r.read_u32() else { break };
        let Some(monitor_of_sink_name) = r.read_string_opt().map(TagString::into_opt) else { break };
        if r.skip_usec().is_none() || r.read_string_opt().is_none() || r.read_u32().is_none() {
            break;
        }
        if let Some(name) = name_opt
            && monitor_of_sink == PA_INVALID_INDEX
            && monitor_of_sink_name.is_none()
            && !is_monitor_name(name)
        {
            approved.indices.insert(index);
            approved.names.insert(name.to_owned());
        }
    }
    approved.default_source_approved = !default_source.is_empty() && approved.names.contains(default_source);
    approved
}

#[must_use]
fn is_monitor_name(name: &str) -> bool {
    name.len() >= 8 && name.as_bytes()[name.len() - 8..].eq_ignore_ascii_case(b".monitor")
}

/// Parsed fields needed to authorize a `COMMAND_CREATE_RECORD_STREAM` request.
#[derive(Debug, PartialEq, Eq)]
struct RecordStreamRequest<'a> {
    source_index: u32,
    source_name: Option<&'a str>,
    direct_on_input_idx: u32,
}

fn parse_create_record_stream(payload: &[u8], client_version: u32) -> Option<RecordStreamRequest<'_>> {
    let mut r = TagReader::new(payload, 10);
    if client_version < 13 {
        let _name = r.read_string_opt()?.into_opt()?;
    }
    r.skip_sample_spec()?;
    r.skip_channel_map()?;
    let source_index = r.read_u32()?;
    let source_name = r.read_string_opt()?.into_opt();
    let _maxlength = r.read_u32()?;
    let _corked = r.read_bool()?;
    let _fragsize = r.read_u32()?;
    if client_version >= 12 {
        for _ in 0..7 {
            let _ = r.read_bool()?;
        }
    }
    let direct_on_input_idx = if client_version >= 13 {
        let _peak_detect = r.read_bool()?;
        let _adjust_latency = r.read_bool()?;
        r.skip_proplist()?;
        r.read_u32()?
    } else {
        PA_INVALID_INDEX
    };
    Some(RecordStreamRequest { source_index, source_name, direct_on_input_idx })
}

/// Per-connection tracking state shared between client->server and server->client proxy threads.
#[derive(Default)]
struct ConnectionPolicyState {
    pending_playback_create_tags: HashSet<u32>,
    owned_sink_inputs: HashSet<u32>,
    channel_to_sink_input: HashMap<u32, u32>,
}

fn authorize_client_command(
    cmd: u32,
    payload: &[u8],
    client_version: u32,
    allow_microphone: bool,
    host_pulse: &Path,
    state: &Arc<Mutex<ConnectionPolicyState>>,
) -> bool {
    // Sink-input inspection / volume / mute MUST target only a stream owned by THIS connection.
    if matches!(cmd, CMD_GET_SINK_INPUT_INFO | CMD_SET_SINK_INPUT_VOLUME | CMD_SET_SINK_INPUT_MUTE) {
        let mut r = TagReader::new(payload, 10);
        let Some(target_index) = r.read_u32() else {
            return false;
        };
        if target_index == PA_INVALID_INDEX {
            return false;
        }
        return state.lock().is_ok_and(|st| st.owned_sink_inputs.contains(&target_index));
    }

    let playback_allowed = matches!(
        cmd,
        CMD_CREATE_PLAYBACK_STREAM
            | CMD_DELETE_PLAYBACK_STREAM
            | CMD_AUTH
            | CMD_SET_CLIENT_NAME
            | CMD_LOOKUP_SINK
            | CMD_DRAIN_PLAYBACK_STREAM
            | CMD_STAT
            | CMD_GET_PLAYBACK_LATENCY
            | CMD_GET_SERVER_INFO
            | CMD_GET_SINK_INFO
            | CMD_GET_SINK_INFO_LIST
            | CMD_CORK_PLAYBACK_STREAM
            | CMD_FLUSH_PLAYBACK_STREAM
            | CMD_TRIGGER_PLAYBACK_STREAM
            | CMD_SET_PLAYBACK_STREAM_NAME
            | CMD_PREBUF_PLAYBACK_STREAM
            | CMD_SET_PLAYBACK_STREAM_BUFFER_ATTR
            | CMD_UPDATE_PLAYBACK_STREAM_SAMPLE_RATE
            | CMD_UPDATE_PLAYBACK_STREAM_PROPLIST
            | CMD_UPDATE_CLIENT_PROPLIST
            | CMD_REMOVE_PLAYBACK_STREAM_PROPLIST
            | CMD_REMOVE_CLIENT_PROPLIST
    );
    if playback_allowed {
        return true;
    }
    if !allow_microphone {
        return false;
    }

    match cmd {
        CMD_CREATE_RECORD_STREAM => {
            let Some(req) = parse_create_record_stream(payload, client_version) else {
                return false;
            };
            if req.direct_on_input_idx != PA_INVALID_INDEX {
                return false;
            }
            let approved = ApprovedMicSources::query_host(host_pulse);
            approved.allows_selector(req.source_index, req.source_name)
        }
        CMD_LOOKUP_SOURCE => {
            let mut r = TagReader::new(payload, 10);
            let Some(TagString::Value(name)) = r.read_string_opt() else {
                return false;
            };
            let approved = ApprovedMicSources::query_host(host_pulse);
            approved.allows_selector(PA_INVALID_INDEX, Some(name))
        }
        CMD_GET_SOURCE_INFO => {
            let mut r = TagReader::new(payload, 10);
            let Some(idx) = r.read_u32() else {
                return false;
            };
            let Some(name_opt) = r.read_string_opt().map(TagString::into_opt) else {
                return false;
            };
            let approved = ApprovedMicSources::query_host(host_pulse);
            approved.allows_selector(idx, name_opt)
        }
        CMD_DELETE_RECORD_STREAM
        | CMD_GET_SOURCE_INFO_LIST
        | CMD_SET_RECORD_STREAM_NAME
        | CMD_GET_RECORD_LATENCY
        | CMD_CORK_RECORD_STREAM
        | CMD_FLUSH_RECORD_STREAM
        | CMD_SET_RECORD_STREAM_BUFFER_ATTR
        | CMD_UPDATE_RECORD_STREAM_SAMPLE_RATE
        | CMD_UPDATE_RECORD_STREAM_PROPLIST
        | CMD_REMOVE_RECORD_STREAM_PROPLIST => true,
        _ => false,
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.push(TAG_U32);
    out.extend_from_slice(&v.to_be_bytes());
}

fn send_control(stream: &mut UnixStream, payload: &[u8]) -> io::Result<()> {
    let mut header = [0_u8; PSTREAM_HEADER_LEN];
    let len = u32::try_from(payload.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too large"))?;
    header[0..4].copy_from_slice(&len.to_be_bytes());
    header[4..8].copy_from_slice(&PSTREAM_CONTROL_CHANNEL.to_be_bytes());
    write_frame(stream, &header, payload)
}

fn recv_reply_for_tag(stream: &mut UnixStream, expected_tag: u32) -> io::Result<Vec<u8>> {
    for _ in 0..32 {
        let (header, payload) = read_frame(stream)?;
        let channel = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        if channel != PSTREAM_CONTROL_CHANNEL {
            continue;
        }
        let Some((cmd, tag)) = parse_control_header(&payload) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "malformed control reply"));
        };
        if tag == expected_tag {
            if cmd == CMD_REPLY {
                return Ok(payload);
            }
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "server returned error"));
        }
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "did not receive expected reply tag"))
}

fn parse_control_header(payload: &[u8]) -> Option<(u32, u32)> {
    if payload.len() < 10 || payload[0] != TAG_U32 || payload[5] != TAG_U32 {
        return None;
    }
    let cmd = u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]);
    let tag = u32::from_be_bytes([payload[6], payload[7], payload[8], payload[9]]);
    Some((cmd, tag))
}

fn strip_version_flags_in_place(payload: &mut [u8]) -> Option<u32> {
    if payload.len() >= 15 && payload[10] == TAG_U32 {
        let ver = u32::from_be_bytes([payload[11], payload[12], payload[13], payload[14]]) & PROTOCOL_VERSION_MASK;
        payload[11..15].copy_from_slice(&ver.to_be_bytes());
        return Some(ver);
    }
    None
}

fn build_error_frame(tag: u32, err_code: u32) -> [u8; PSTREAM_HEADER_LEN + 15] {
    let mut out = [0_u8; PSTREAM_HEADER_LEN + 15];
    out[0..4].copy_from_slice(&15_u32.to_be_bytes());
    out[4..8].copy_from_slice(&PSTREAM_CONTROL_CHANNEL.to_be_bytes());
    out[PSTREAM_HEADER_LEN] = TAG_U32;
    out[PSTREAM_HEADER_LEN + 1..PSTREAM_HEADER_LEN + 5].copy_from_slice(&CMD_ERROR.to_be_bytes());
    out[PSTREAM_HEADER_LEN + 5] = TAG_U32;
    out[PSTREAM_HEADER_LEN + 6..PSTREAM_HEADER_LEN + 10].copy_from_slice(&tag.to_be_bytes());
    out[PSTREAM_HEADER_LEN + 10] = TAG_U32;
    out[PSTREAM_HEADER_LEN + 11..PSTREAM_HEADER_LEN + 15].copy_from_slice(&err_code.to_be_bytes());
    out
}

fn read_frame(stream: &mut UnixStream) -> io::Result<([u8; PSTREAM_HEADER_LEN], Vec<u8>)> {
    let mut header = [0_u8; PSTREAM_HEADER_LEN];
    stream.read_exact(&mut header)?;
    let len = usize::try_from(u32::from_be_bytes([header[0], header[1], header[2], header[3]]))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length overflow"))?;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame exceeds maximum size"));
    }
    let mut payload = vec![0_u8; len];
    if len > 0 {
        stream.read_exact(&mut payload)?;
    }
    Ok((header, payload))
}

fn write_frame(stream: &mut UnixStream, header: &[u8; PSTREAM_HEADER_LEN], payload: &[u8]) -> io::Result<()> {
    stream.write_all(header)?;
    if !payload.is_empty() {
        stream.write_all(payload)?;
    }
    stream.flush()
}

fn handle_pulse_client(client_read: UnixStream, host_pulse: &Path, allow_microphone: bool) -> io::Result<()> {
    let mut server_write = UnixStream::connect(host_pulse)?;
    let mut server_read = server_write.try_clone()?;
    let client_write = Arc::new(Mutex::new(client_read.try_clone()?));
    let pending_auth_tag = Arc::new(AtomicU32::new(NO_PENDING_AUTH_TAG));
    let negotiated_version = Arc::new(AtomicU32::new(35));
    let policy_state = Arc::new(Mutex::new(ConnectionPolicyState::default()));

    // Server -> client thread: strip SHM/MEMFD flags on AUTH reply, track owned sink_inputs, and
    // drop srbchannel switches.
    let client_write_s2c = Arc::clone(&client_write);
    let auth_tag_s2c = Arc::clone(&pending_auth_tag);
    let ver_s2c = Arc::clone(&negotiated_version);
    let state_s2c = Arc::clone(&policy_state);
    let s2c = thread::spawn(move || {
        while let Ok((header, mut payload)) = read_frame(&mut server_read) {
            let channel = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
            if channel == PSTREAM_CONTROL_CHANNEL
                && let Some((cmd, tag)) = parse_control_header(&payload)
            {
                if cmd == CMD_ENABLE_SRBCHANNEL {
                    continue;
                }
                if cmd == CMD_REPLY && tag == auth_tag_s2c.load(Ordering::Acquire) {
                    if let Some(srv_ver) = strip_version_flags_in_place(&mut payload) {
                        let cur = ver_s2c.load(Ordering::Acquire);
                        ver_s2c.store(cur.min(srv_ver), Ordering::Release);
                    }
                    auth_tag_s2c.store(NO_PENDING_AUTH_TAG, Ordering::Release);
                } else if (cmd == CMD_REPLY || cmd == CMD_ERROR)
                    && let Ok(mut st) = state_s2c.lock()
                    && st.pending_playback_create_tags.remove(&tag)
                    && cmd == CMD_REPLY
                {
                    let mut r = TagReader::new(&payload, 10);
                    if let (Some(stream_ch), Some(sink_input_idx)) = (r.read_u32(), r.read_u32()) {
                        st.owned_sink_inputs.insert(sink_input_idx);
                        st.channel_to_sink_input.insert(stream_ch, sink_input_idx);
                    }
                }
            }
            let Ok(mut cw) = client_write_s2c.lock() else {
                break;
            };
            if write_frame(&mut cw, &header, &payload).is_err() {
                break;
            }
        }
        // Propagate upstream audio disconnection to the client immediately so any blocked
        // client read / pending request observes EOF and enters normal reconnect handling.
        if let Ok(cw) = client_write_s2c.lock() {
            let _ = cw.shutdown(std::net::Shutdown::Both);
        }
    });

    // Client -> server loop: enforce strict allowlist, per-connection stream ownership, and
    // resolved non-monitor microphone source verification.
    let mut client_in = client_read;
    while let Ok((header, mut payload)) = read_frame(&mut client_in) {
        let channel = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
        let flags = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
        if (flags & FLAG_SHM_MASK) != 0 {
            break;
        }
        if channel == PSTREAM_CONTROL_CHANNEL {
            let Some((cmd, tag)) = parse_control_header(&payload) else {
                break;
            };
            let client_ver = negotiated_version.load(Ordering::Acquire);
            if !authorize_client_command(cmd, &payload, client_ver, allow_microphone, host_pulse, &policy_state) {
                let err_frame = build_error_frame(tag, PA_ERR_ACCESS);
                let Ok(mut cw) = client_write.lock() else {
                    break;
                };
                if cw.write_all(&err_frame).is_err() || cw.flush().is_err() {
                    break;
                }
                continue;
            }
            if cmd == CMD_AUTH {
                if let Some(cli_ver) = strip_version_flags_in_place(&mut payload) {
                    negotiated_version.store(cli_ver, Ordering::Release);
                }
                pending_auth_tag.store(tag, Ordering::Release);
            } else if cmd == CMD_CREATE_PLAYBACK_STREAM {
                if let Ok(mut st) = policy_state.lock() {
                    st.pending_playback_create_tags.insert(tag);
                }
            } else if cmd == CMD_DELETE_PLAYBACK_STREAM {
                let mut r = TagReader::new(&payload, 10);
                if let Some(stream_ch) = r.read_u32()
                    && let Ok(mut st) = policy_state.lock()
                    && let Some(idx) = st.channel_to_sink_input.remove(&stream_ch)
                {
                    st.owned_sink_inputs.remove(&idx);
                }
            }
        }
        if write_frame(&mut server_write, &header, &payload).is_err() {
            break;
        }
    }

    let _ = server_write.shutdown(std::net::Shutdown::Both);
    if let Ok(cw) = client_write.lock() {
        let _ = cw.shutdown(std::net::Shutdown::Both);
    }
    let _ = s2c.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag_cmd(cmd: u32, tag: u32, extra: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(10 + extra.len());
        put_u32(&mut out, cmd);
        put_u32(&mut out, tag);
        out.extend_from_slice(extra);
        out
    }

    fn build_record_stream_payload(
        tag: u32,
        source_index: u32,
        source_name: Option<&str>,
        direct_on_input: u32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, CMD_CREATE_RECORD_STREAM);
        put_u32(&mut out, tag);
        out.push(TAG_SAMPLE_SPEC);
        out.extend_from_slice(&[3, 2, 0, 0, 0xAC, 0x44]); // S16LE, 2ch, 44100 Hz
        out.push(TAG_CHANNEL_MAP);
        out.extend_from_slice(&[2, 1, 2]);
        put_u32(&mut out, source_index);
        match source_name {
            Some(s) => {
                out.push(TAG_STRING);
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            None => out.push(TAG_STRING_NULL),
        }
        put_u32(&mut out, 4096); // maxlength
        out.push(TAG_BOOLEAN_FALSE); // corked
        put_u32(&mut out, 1024); // fragsize
        out.extend_from_slice(&[TAG_BOOLEAN_FALSE; 7]); // v12 flags
        out.extend_from_slice(&[TAG_BOOLEAN_FALSE; 2]); // v13 peak_detect, adjust_latency
        out.push(TAG_PROPLIST);
        out.push(TAG_STRING_NULL); // empty proplist terminator
        put_u32(&mut out, direct_on_input);
        out
    }

    #[test]
    fn approved_mic_sources_rejects_monitor_by_index_name_or_default() {
        let mut approved = ApprovedMicSources::default();
        approved.indices.insert(42);
        approved.names.insert("alsa_input.usb-mic".to_owned());
        approved.default_source_approved = false; // e.g., host default source is a sink monitor

        // Physical microphone by index or name is allowed.
        assert!(approved.allows_selector(42, None));
        assert!(approved.allows_selector(PA_INVALID_INDEX, Some("alsa_input.usb-mic")));
        // Monitor source targeted by numeric index (e.g. 99) MUST be rejected.
        assert!(!approved.allows_selector(99, None));
        // Monitor source by name or `@DEFAULT_MONITOR@` MUST be rejected.
        assert!(!approved.allows_selector(PA_INVALID_INDEX, Some("alsa_output.pci.monitor")));
        assert!(!approved.allows_selector(PA_INVALID_INDEX, Some("@DEFAULT_MONITOR@")));
        // Implicit default / `@DEFAULT_SOURCE@` MUST be rejected when host default is a monitor.
        assert!(!approved.allows_selector(PA_INVALID_INDEX, None));
        assert!(!approved.allows_selector(PA_INVALID_INDEX, Some("@DEFAULT_SOURCE@")));
        // Setting BOTH index and name is invalid and rejected.
        assert!(!approved.allows_selector(42, Some("alsa_input.usb-mic")));
    }

    #[test]
    fn record_stream_parser_extracts_index_name_and_direct_on_input() {
        let p = build_record_stream_payload(7, 99, None, PA_INVALID_INDEX);
        assert_eq!(
            parse_create_record_stream(&p, 35),
            Some(RecordStreamRequest { source_index: 99, source_name: None, direct_on_input_idx: PA_INVALID_INDEX })
        );

        let p_direct = build_record_stream_payload(8, PA_INVALID_INDEX, Some("alsa_input.mic"), 123);
        assert_eq!(
            parse_create_record_stream(&p_direct, 35),
            Some(RecordStreamRequest {
                source_index: PA_INVALID_INDEX,
                source_name: Some("alsa_input.mic"),
                direct_on_input_idx: 123,
            })
        );
    }

    #[test]
    fn sink_input_controls_are_strictly_limited_to_connection_owned_streams() {
        let state = Arc::new(Mutex::new(ConnectionPolicyState::default()));
        state.lock().unwrap().owned_sink_inputs.insert(55);
        let dummy = Path::new("/nonexistent");

        let mut own_vol = Vec::new();
        put_u32(&mut own_vol, CMD_SET_SINK_INPUT_VOLUME);
        put_u32(&mut own_vol, 1);
        put_u32(&mut own_vol, 55);
        assert!(authorize_client_command(CMD_SET_SINK_INPUT_VOLUME, &own_vol, 35, false, dummy, &state));

        let mut other_vol = Vec::new();
        put_u32(&mut other_vol, CMD_SET_SINK_INPUT_VOLUME);
        put_u32(&mut other_vol, 2);
        put_u32(&mut other_vol, 77); // another desktop app's stream
        assert!(!authorize_client_command(CMD_SET_SINK_INPUT_VOLUME, &other_vol, 35, false, dummy, &state));

        let mut other_mute = Vec::new();
        put_u32(&mut other_mute, CMD_SET_SINK_INPUT_MUTE);
        put_u32(&mut other_mute, 3);
        put_u32(&mut other_mute, 77);
        assert!(!authorize_client_command(CMD_SET_SINK_INPUT_MUTE, &other_mute, 35, false, dummy, &state));

        let mut other_info = Vec::new();
        put_u32(&mut other_info, CMD_GET_SINK_INPUT_INFO);
        put_u32(&mut other_info, 4);
        put_u32(&mut other_info, 77);
        assert!(!authorize_client_command(CMD_GET_SINK_INPUT_INFO, &other_info, 35, false, dummy, &state));

        // Admin commands stay denied even with microphone access granted.
        assert!(!authorize_client_command(
            CMD_ENABLE_SRBCHANNEL,
            &tag_cmd(CMD_ENABLE_SRBCHANNEL, 5, &[]),
            35,
            true,
            dummy,
            &state
        ));
        assert!(!authorize_client_command(7, &tag_cmd(7, 6, &[]), 35, true, dummy, &state));
        assert!(!authorize_client_command(51, &tag_cmd(51, 7, &[]), 35, true, dummy, &state));
        assert!(!authorize_client_command(36, &tag_cmd(36, 8, &[]), 35, true, dummy, &state));
    }

    #[test]
    fn strip_version_flags_clears_shm_and_memfd_bits() {
        let mut auth = tag_cmd(CMD_AUTH, 1, &[TAG_U32, 0xC0, 0x00, 0x00, 35]);
        assert_eq!(strip_version_flags_in_place(&mut auth), Some(35));
        assert_eq!(&auth[11..15], &35_u32.to_be_bytes());
    }

    #[test]
    fn proxy_rejects_record_stream_with_pa_err_access_without_touching_upstream() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let upstream_sock = tmp.path().join("upstream.sock");
        let upstream = UnixListener::bind(&upstream_sock).expect("bind upstream");
        let upstream_saw_record = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&upstream_saw_record);
        let srv = thread::spawn(move || {
            if let Ok((mut s, _)) = upstream.accept() {
                while let Ok((_, payload)) = read_frame(&mut s) {
                    if let Some((cmd, _)) = parse_control_header(&payload)
                        && cmd == CMD_CREATE_RECORD_STREAM
                    {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            }
        });

        let proxy = start_pulse_audio_proxy_at(&tmp.path().join("pa"), upstream_sock, false).expect("start proxy");
        let mut cli = UnixStream::connect(proxy.socket_path()).expect("connect proxy");
        cli.set_read_timeout(Some(Duration::from_secs(2))).expect("timeout");

        let rec_payload = build_record_stream_payload(42, PA_INVALID_INDEX, None, PA_INVALID_INDEX);
        send_control(&mut cli, &rec_payload).expect("send record cmd");

        let (_, reply) = read_frame(&mut cli).expect("read error reply");
        assert_eq!(parse_control_header(&reply), Some((CMD_ERROR, 42)));
        assert_eq!(reply[10], TAG_U32);
        assert_eq!(u32::from_be_bytes([reply[11], reply[12], reply[13], reply[14]]), PA_ERR_ACCESS);
        drop(cli);
        drop(proxy);
        let _ = srv.join();
        assert!(!upstream_saw_record.load(Ordering::Relaxed), "blocked command must never reach upstream daemon");
    }

    #[test]
    fn live_pipewire_pulse_proxy_enforces_playback_only_stream_ownership_and_non_monitor_mic() {
        let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
            return;
        };
        let host_pulse = rt.join("pulse/native");
        if !host_pulse.exists() || !Path::new("/usr/bin/pactl").is_file() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");

        // Verify live host query separates physical inputs from `.monitor` loopback sources.
        let live_approved = ApprovedMicSources::query_host(&host_pulse);
        assert!(
            live_approved.names.iter().all(|n| !is_monitor_name(n)),
            "approved mic set must never contain .monitor sources: {:?}",
            live_approved.names
        );

        // 1. Default playback-only mode (`allow_microphone = false`).
        let proxy_ro = start_pulse_audio_proxy_at(&tmp.path().join("pa-ro"), host_pulse.clone(), false)
            .expect("start playback-only proxy");
        let server_ro = format!("unix:{}", proxy_ro.socket_path().display());

        let info_out = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_ro)
            .arg("info")
            .output()
            .expect("pactl info");
        assert!(info_out.status.success(), "pactl info must succeed: {}", String::from_utf8_lossy(&info_out.stderr));

        let sinks_out = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_ro)
            .args(["list", "sinks", "short"])
            .output()
            .expect("pactl list sinks");
        assert!(
            sinks_out.status.success(),
            "pactl list sinks must succeed: {}",
            String::from_utf8_lossy(&sinks_out.stderr)
        );

        let sources_ro = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_ro)
            .args(["list", "sources", "short"])
            .output()
            .expect("pactl list sources");
        assert!(!sources_ro.status.success(), "playback-only proxy MUST reject source enumeration");

        // Mutating an unowned sink input MUST be rejected with Access denied.
        let alien_mute = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_ro)
            .args(["set-sink-input-mute", "1", "1"])
            .output()
            .expect("pactl set-sink-input-mute");
        assert!(!alien_mute.status.success(), "unowned sink-input mute MUST be rejected");

        if Path::new("/usr/bin/parecord").is_file() {
            let rec_ro = std::process::Command::new("/usr/bin/parecord")
                .env("PULSE_SERVER", &server_ro)
                .args(["--raw", "/dev/null"])
                .output()
                .expect("parecord");
            assert!(!rec_ro.status.success(), "playback-only proxy MUST reject parecord capture stream");
        }
        drop(proxy_ro);

        // 2. Explicit microphone grant (`allow_microphone = true`):
        //    even with mic consent, targeting a sink `.monitor` source by numeric index or name
        //    MUST be rejected!
        let host_sources = std::process::Command::new("/usr/bin/pactl")
            .args(["list", "sources", "short"])
            .output()
            .expect("host pactl list sources");
        let monitor_entry = String::from_utf8_lossy(&host_sources.stdout).lines().find_map(|line| {
            let mut cols = line.split_whitespace();
            let idx = cols.next()?.parse::<u32>().ok()?;
            let name = cols.next()?.to_owned();
            is_monitor_name(&name).then_some((idx, name))
        });

        let proxy_mic =
            start_pulse_audio_proxy_at(&tmp.path().join("pa-mic"), host_pulse, true).expect("start mic proxy");
        let server_mic = format!("unix:{}", proxy_mic.socket_path().display());

        let vol_mic = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_mic)
            .args(["set-sink-volume", "@DEFAULT_SINK@", "50%"])
            .output()
            .expect("pactl set-sink-volume");
        assert!(!vol_mic.status.success(), "host master sink volume mutation must stay blocked");

        if let Some((mon_idx, mon_name)) = monitor_entry
            && Path::new("/usr/bin/parecord").is_file()
        {
            let rec_mon_name = std::process::Command::new("/usr/bin/parecord")
                .env("PULSE_SERVER", &server_mic)
                .args(["--device", &mon_name, "--raw", "/dev/null"])
                .output()
                .expect("parecord monitor by name");
            assert!(!rec_mon_name.status.success(), "monitor source by name MUST be rejected even with mic consent");

            let rec_mon_idx = std::process::Command::new("/usr/bin/parecord")
                .env("PULSE_SERVER", &server_mic)
                .args(["--device", &mon_idx.to_string(), "--raw", "/dev/null"])
                .output()
                .expect("parecord monitor by index");
            assert!(
                !rec_mon_idx.status.success(),
                "monitor source by numeric index ({mon_idx}) MUST be rejected even with mic consent"
            );
        }
        drop(proxy_mic);
    }

    #[test]
    fn upstream_disconnect_propagates_eof_to_client_without_blocking() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mock_upstream = tmp.path().join("mock-upstream.sock");
        let upstream_listener = UnixListener::bind(&mock_upstream).expect("bind mock upstream");

        let upstream_thread = thread::spawn(move || {
            let (mut srv, _) = upstream_listener.accept().expect("accept proxy upstream");
            let (hdr, payload) = read_frame(&mut srv).expect("read client auth");
            let (_, tag) = parse_control_header(&payload).expect("parse auth header");
            // Reply to AUTH and then immediately close the upstream socket (simulating PipeWire restart).
            let mut reply = Vec::new();
            put_u32(&mut reply, CMD_REPLY);
            put_u32(&mut reply, tag);
            put_u32(&mut reply, 35);
            let mut rhdr = hdr;
            rhdr[0..4].copy_from_slice(&(u32::try_from(reply.len()).expect("len").to_be_bytes()));
            write_frame(&mut srv, &rhdr, &reply).expect("write auth reply");
            drop(srv);
        });

        let proxy =
            start_pulse_audio_proxy_at(&tmp.path().join("pa-eof"), mock_upstream, false).expect("start eof proxy");
        let mut client = UnixStream::connect(proxy.socket_path()).expect("connect proxy");
        client.set_read_timeout(Some(Duration::from_secs(2))).expect("read timeout");

        let mut auth = Vec::new();
        put_u32(&mut auth, CMD_AUTH);
        put_u32(&mut auth, 1);
        put_u32(&mut auth, 35);
        send_control(&mut client, &auth).expect("send auth");

        // Receive the AUTH reply, then confirm the very next read returns clean EOF (not timeout).
        let (_rhdr, rpayload) = read_frame(&mut client).expect("read auth reply");
        assert_eq!(parse_control_header(&rpayload), Some((CMD_REPLY, 1)));

        let mut probe = [0_u8; 1];
        let n = client.read(&mut probe).expect("client read after upstream close must return EOF, not timeout");
        assert_eq!(n, 0, "upstream audio disconnect must close client socket with EOF");

        upstream_thread.join().expect("upstream thread");
        drop(proxy);
    }
}
