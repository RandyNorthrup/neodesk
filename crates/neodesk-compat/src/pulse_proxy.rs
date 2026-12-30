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
//! - Enforces a strict command allowlist: audio playback works out of the box, while microphone
//!   capture (`COMMAND_CREATE_RECORD_STREAM`, source queries/controls) is rejected with
//!   `PA_ERR_ACCESS` (`1`) unless BOTH the APK declares `android.permission.RECORD_AUDIO` AND
//!   the user has explicitly granted `microphone` access in `grants/<pkg>.json`.
//! - Always blocks administrative / eavesdropping commands (`LOAD_MODULE`, `KILL_*`,
//!   `GET_CLIENT_INFO*`, `SET_SINK_VOLUME`, `SET_SINK_MUTE`, `EXIT`, `EXTENSION`,
//!   `SEND_OBJECT_MESSAGE`) and sink `.monitor` loopback capture targets.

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

const TAG_STRING: u8 = b't';
const TAG_U32: u8 = b'L';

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

#[must_use]
fn is_client_command_allowed(cmd: u32, payload: &[u8], allow_microphone: bool) -> bool {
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
            | CMD_GET_SINK_INPUT_INFO
            | CMD_SET_SINK_INPUT_VOLUME
            | CMD_CORK_PLAYBACK_STREAM
            | CMD_FLUSH_PLAYBACK_STREAM
            | CMD_TRIGGER_PLAYBACK_STREAM
            | CMD_SET_PLAYBACK_STREAM_NAME
            | CMD_PREBUF_PLAYBACK_STREAM
            | CMD_SET_SINK_INPUT_MUTE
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
    let record_allowed = matches!(
        cmd,
        CMD_CREATE_RECORD_STREAM
            | CMD_DELETE_RECORD_STREAM
            | CMD_LOOKUP_SOURCE
            | CMD_GET_SOURCE_INFO
            | CMD_GET_SOURCE_INFO_LIST
            | CMD_SET_RECORD_STREAM_NAME
            | CMD_GET_RECORD_LATENCY
            | CMD_CORK_RECORD_STREAM
            | CMD_FLUSH_RECORD_STREAM
            | CMD_SET_RECORD_STREAM_BUFFER_ATTR
            | CMD_UPDATE_RECORD_STREAM_SAMPLE_RATE
            | CMD_UPDATE_RECORD_STREAM_PROPLIST
            | CMD_REMOVE_RECORD_STREAM_PROPLIST
    );
    // Even with explicit microphone consent, block `.monitor` sink-loopback capture so an app
    // cannot record audio played by other desktop applications.
    let blocked_monitor = matches!(cmd, CMD_CREATE_RECORD_STREAM | CMD_LOOKUP_SOURCE | CMD_GET_SOURCE_INFO)
        && payload_references_monitor_source(payload);
    allow_microphone && record_allowed && !blocked_monitor
}

/// Inspect null-terminated `TAG_STRING` slices inside a `PulseAudio` control tagstruct for any
/// `.monitor` sink-loopback source reference (case-insensitive).
#[must_use]
fn payload_references_monitor_source(payload: &[u8]) -> bool {
    let mut i = 10;
    while i < payload.len() {
        if payload[i] == TAG_STRING {
            let start = i + 1;
            if let Some(rel_end) = payload[start..].iter().position(|&b| b == 0) {
                let s = &payload[start..start + rel_end];
                if s.len() >= 8 && s[s.len() - 8..].eq_ignore_ascii_case(b".monitor") {
                    return true;
                }
                i = start + rel_end + 1;
                continue;
            }
            break;
        }
        i += 1;
    }
    false
}

fn parse_control_header(payload: &[u8]) -> Option<(u32, u32)> {
    if payload.len() < 10 || payload[0] != TAG_U32 || payload[5] != TAG_U32 {
        return None;
    }
    let cmd = u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]);
    let tag = u32::from_be_bytes([payload[6], payload[7], payload[8], payload[9]]);
    Some((cmd, tag))
}

fn strip_version_flags_in_place(payload: &mut [u8]) {
    if payload.len() >= 15 && payload[10] == TAG_U32 {
        let ver = u32::from_be_bytes([payload[11], payload[12], payload[13], payload[14]]);
        let clean = (ver & PROTOCOL_VERSION_MASK).to_be_bytes();
        payload[11..15].copy_from_slice(&clean);
    }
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

    // Server -> client thread: strip SHM/MEMFD flags on AUTH reply and drop srbchannel switches.
    let client_write_s2c = Arc::clone(&client_write);
    let auth_tag_s2c = Arc::clone(&pending_auth_tag);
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
                    strip_version_flags_in_place(&mut payload);
                    auth_tag_s2c.store(NO_PENDING_AUTH_TAG, Ordering::Release);
                }
            }
            let Ok(mut cw) = client_write_s2c.lock() else {
                break;
            };
            if write_frame(&mut cw, &header, &payload).is_err() {
                break;
            }
        }
    });

    // Client -> server loop: enforce strict allowlist and strip SHM/MEMFD flags.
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
            if !is_client_command_allowed(cmd, &payload, allow_microphone) {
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
                strip_version_flags_in_place(&mut payload);
                pending_auth_tag.store(tag, Ordering::Release);
            }
        }
        if write_frame(&mut server_write, &header, &payload).is_err() {
            break;
        }
    }

    let _ = server_write.shutdown(std::net::Shutdown::Both);
    let _ = s2c.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag_cmd(cmd: u32, tag: u32, extra: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(10 + extra.len());
        out.push(TAG_U32);
        out.extend_from_slice(&cmd.to_be_bytes());
        out.push(TAG_U32);
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(extra);
        out
    }

    #[test]
    fn playback_only_policy_allows_playback_and_blocks_recording_and_admin() {
        let auth = tag_cmd(CMD_AUTH, 1, &[TAG_U32, 0xC0, 0x00, 0x00, 35]);
        assert!(is_client_command_allowed(CMD_AUTH, &auth, false));
        assert!(is_client_command_allowed(
            CMD_CREATE_PLAYBACK_STREAM,
            &tag_cmd(CMD_CREATE_PLAYBACK_STREAM, 2, &[]),
            false
        ));
        assert!(!is_client_command_allowed(
            CMD_CREATE_RECORD_STREAM,
            &tag_cmd(CMD_CREATE_RECORD_STREAM, 3, &[]),
            false
        ));
        assert!(!is_client_command_allowed(
            CMD_GET_SOURCE_INFO_LIST,
            &tag_cmd(CMD_GET_SOURCE_INFO_LIST, 4, &[]),
            false
        ));
        // Admin / eavesdropping commands are blocked even when microphone access is granted.
        assert!(!is_client_command_allowed(CMD_ENABLE_SRBCHANNEL, &tag_cmd(CMD_ENABLE_SRBCHANNEL, 5, &[]), true));
        assert!(!is_client_command_allowed(7, &tag_cmd(7, 6, &[]), true)); // COMMAND_EXIT
        assert!(!is_client_command_allowed(51, &tag_cmd(51, 7, &[]), true)); // COMMAND_LOAD_MODULE
        assert!(!is_client_command_allowed(36, &tag_cmd(36, 8, &[]), true)); // COMMAND_SET_SINK_VOLUME
    }

    #[test]
    fn microphone_grant_allows_mic_capture_but_still_blocks_sink_monitors() {
        let normal_rec = tag_cmd(CMD_CREATE_RECORD_STREAM, 10, b"talsa_input.pci-0000.analog-stereo\0");
        assert!(is_client_command_allowed(CMD_CREATE_RECORD_STREAM, &normal_rec, true));

        let monitor_rec = tag_cmd(CMD_CREATE_RECORD_STREAM, 11, b"talsa_output.pci-0000.analog-stereo.monitor\0");
        assert!(
            !is_client_command_allowed(CMD_CREATE_RECORD_STREAM, &monitor_rec, true),
            "sink .monitor loopback capture must always be blocked"
        );
    }

    #[test]
    fn strip_version_flags_clears_shm_and_memfd_bits() {
        let mut auth = tag_cmd(CMD_AUTH, 1, &[TAG_U32, 0xC0, 0x00, 0x00, 35]);
        strip_version_flags_in_place(&mut auth);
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

        let rec_payload = tag_cmd(CMD_CREATE_RECORD_STREAM, 42, &[]);
        let mut hdr = [0_u8; PSTREAM_HEADER_LEN];
        hdr[0..4].copy_from_slice(&u32::try_from(rec_payload.len()).unwrap().to_be_bytes());
        hdr[4..8].copy_from_slice(&PSTREAM_CONTROL_CHANNEL.to_be_bytes());
        write_frame(&mut cli, &hdr, &rec_payload).expect("send record cmd");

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
    fn live_pipewire_pulse_proxy_enforces_playback_only_and_blocks_capture_and_admin() {
        let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
            return;
        };
        let host_pulse = rt.join("pulse/native");
        if !host_pulse.exists() || !Path::new("/usr/bin/pactl").is_file() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");

        // 1. Default playback-only mode (`allow_microphone = false`):
        //    server info & sink listing succeed, while source listing & volume admin are denied.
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
        assert!(
            !sources_ro.status.success(),
            "playback-only proxy MUST reject source enumeration (stdout={})",
            String::from_utf8_lossy(&sources_ro.stdout)
        );
        assert!(
            String::from_utf8_lossy(&sources_ro.stderr).to_ascii_lowercase().contains("access denied"),
            "expected Access denied, got: {}",
            String::from_utf8_lossy(&sources_ro.stderr)
        );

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
        //    source listing succeeds, while host volume admin (`set-sink-volume`) stays denied.
        let proxy_mic =
            start_pulse_audio_proxy_at(&tmp.path().join("pa-mic"), host_pulse, true).expect("start mic proxy");
        let server_mic = format!("unix:{}", proxy_mic.socket_path().display());

        let sources_mic = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_mic)
            .args(["list", "sources", "short"])
            .output()
            .expect("pactl list sources mic");
        assert!(
            sources_mic.status.success(),
            "mic-granted proxy must allow source listing: {}",
            String::from_utf8_lossy(&sources_mic.stderr)
        );

        let vol_mic = std::process::Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", &server_mic)
            .args(["set-sink-volume", "@DEFAULT_SINK@", "50%"])
            .output()
            .expect("pactl set-sink-volume");
        assert!(!vol_mic.status.success(), "host master sink volume mutation must stay blocked");
        drop(proxy_mic);
    }
}
