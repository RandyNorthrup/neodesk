// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The request/reply protocol between NeoDesk commands and its resident processes.
//!
//! A message is a 4-byte big-endian length followed by that many bytes of UTF-8 JSON. Requests are
//! `{"v": 1, "cmd": <name>, "args": {...}}`; replies are `{"ok": true, "result": ...}` or
//! `{"ok": false, "error": <message>}`. Messages over [`MAX_MESSAGE`] bytes, non-objects and unknown versions are
//! rejected. The wire format is the Python implementation's, so native and Python processes talk to each other.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::pyrepr;

/// The protocol version every request carries.
pub const PROTOCOL_VERSION: i64 = 1;
/// The resident desktop process's socket name.
pub const WARM_SOCKET: &str = "warm";
/// File Explorer's resident process's socket name (`neodesk-explorer.sock`).
pub const EXPLORER_SOCKET: &str = "explorer";
/// The file in `$XDG_RUNTIME_DIR` that says a screen recording is under way (`{"started": unix seconds}`): the
/// desktop process writes it when a recording starts and removes it when it stops; the bar follows it.
pub const RECORDING_FILE: &str = "neodesk-recording.json";
/// The largest message, in bytes.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// How long a command waits for an answer by default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a server waits for a client to send its request.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(1);
/// A listening socket's mode: only the user's own processes may connect.
pub const SOCKET_MODE: u32 = 0o600;
const STAT_START_FIELD: usize = 21; // starttime in /proc/<pid>/stat, counted after the command name (fields 3 on)

/// A message that does not follow the protocol, or a failure to exchange it.
#[derive(Debug)]
pub enum IpcError {
    /// The message breaks the protocol.
    Protocol(String),
    /// The other side handled the request and reported a failure.
    Remote(String),
    /// The socket could not be reached or failed mid-message (not running, refused, timed out).
    Io(io::Error),
}

impl IpcError {
    /// Whether no process listens at the socket: the service isn't running.
    #[must_use]
    pub fn is_not_running(&self) -> bool {
        let Self::Io(err) = self else {
            return false;
        };
        matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
    }
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(message) | Self::Remote(message) => f.write_str(message),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for IpcError {}

impl From<io::Error> for IpcError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// One command for a resident process.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The command's name.
    pub cmd: String,
    /// Its arguments.
    pub args: Map<String, Value>,
}

impl Request {
    /// A request without arguments.
    #[must_use]
    pub fn new(cmd: &str) -> Self {
        Self { cmd: cmd.to_owned(), args: Map::new() }
    }

    /// The request with one more argument.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.args.insert(key.to_owned(), value.into());
        self
    }
}

/// Frame `payload` for the wire.
///
/// # Errors
/// [`IpcError::Protocol`] when the message is larger than [`MAX_MESSAGE`].
pub fn encode(payload: &Value) -> Result<Vec<u8>, IpcError> {
    let body = serialize(payload);
    if body.len() > MAX_MESSAGE {
        return Err(IpcError::Protocol(format!("message of {} bytes exceeds {MAX_MESSAGE}", body.len())));
    }
    let length = u32::try_from(body.len()).map_err(|_| IpcError::Protocol("message too long".to_owned()))?;
    let mut framed = length.to_be_bytes().to_vec();
    framed.extend_from_slice(&body);
    Ok(framed)
}

/// JSON as Python's `json.dumps(payload, separators=(",", ":"))` writes it (non-ASCII escaped as `\uXXXX`).
fn serialize(payload: &Value) -> Vec<u8> {
    let compact = payload.to_string();
    let mut out = String::with_capacity(compact.len());
    for c in compact.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.into_bytes()
}

/// Parse one message body (without its header).
///
/// # Errors
/// [`IpcError::Protocol`] when it is not UTF-8 JSON or not an object.
pub fn decode_body(body: &[u8]) -> Result<Map<String, Value>, IpcError> {
    let text =
        std::str::from_utf8(body).map_err(|err| IpcError::Protocol(format!("message is not UTF-8 JSON: {err}")))?;
    let value: Value =
        serde_json::from_str(text).map_err(|err| IpcError::Protocol(format!("message is not UTF-8 JSON: {err}")))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(IpcError::Protocol("message is not a JSON object".to_owned())),
    }
}

/// Validate a decoded request.
///
/// # Errors
/// [`IpcError::Protocol`] for another protocol version, no command, or arguments that are not an object.
pub fn parse_request(payload: &Map<String, Value>) -> Result<Request, IpcError> {
    if payload.get("v").and_then(Value::as_i64) != Some(PROTOCOL_VERSION) || payload.get("v").is_some_and(Value::is_f64)
    {
        return Err(IpcError::Protocol(format!(
            "unsupported protocol version {}",
            payload.get("v").map_or_else(|| "None".to_owned(), pyrepr::json)
        )));
    }
    let cmd = match payload.get("cmd") {
        Some(Value::String(cmd)) if !cmd.is_empty() => cmd.clone(),
        _ => return Err(IpcError::Protocol("request has no command".to_owned())),
    };
    let args = match payload.get("args") {
        None => Map::new(),
        Some(Value::Object(args)) => args.clone(),
        Some(_) => return Err(IpcError::Protocol("request arguments are not an object".to_owned())),
    };
    Ok(Request { cmd, args })
}

/// Read one framed message from `stream`.
///
/// # Errors
/// [`IpcError::Protocol`] for an oversized or malformed message or a connection closed mid-message,
/// [`IpcError::Io`] for a socket failure.
pub fn receive(stream: &mut impl Read) -> Result<Map<String, Value>, IpcError> {
    let mut header = [0u8; 4];
    read_exact(stream, &mut header)?;
    let size = u32::from_be_bytes(header) as usize;
    if size > MAX_MESSAGE {
        return Err(IpcError::Protocol(format!("message of {size} bytes exceeds {MAX_MESSAGE}")));
    }
    let mut body = vec![0u8; size];
    read_exact(stream, &mut body)?;
    decode_body(&body)
}

fn read_exact(stream: &mut impl Read, buffer: &mut [u8]) -> Result<(), IpcError> {
    stream.read_exact(buffer).map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            IpcError::Protocol("connection closed mid-message".to_owned())
        } else {
            IpcError::Io(err)
        }
    })
}

/// When process `pid` started, on the boot clock in seconds (None when the kernel cannot say).
#[must_use]
pub fn process_started(pid: &str, proc: &Path) -> Option<f64> {
    let stat = fs::read_to_string(proc.join(pid).join("stat")).ok()?;
    let after_name = stat.rsplit_once(')')?.1; // the command name may contain spaces and parentheses
    let ticks: u64 = after_name.split_whitespace().nth(STAT_START_FIELD - 2)?.parse().ok()?;
    #[allow(clippy::cast_precision_loss)] // clock ticks since boot fit a double exactly for centuries
    Some(ticks as f64 / clock_ticks_per_second())
}

/// The kernel's clock tick rate for `/proc/<pid>/stat` (`USER_HZ`: 100 on every Linux build NeoDesk supports).
fn clock_ticks_per_second() -> f64 {
    100.0
}

/// The boot clock now, in seconds (it keeps counting through suspend, as the kernel's process start times do).
#[must_use]
pub fn boot_clock_now() -> Option<f64> {
    let now = nix::time::clock_gettime(nix::time::ClockId::CLOCK_BOOTTIME).ok()?;
    #[allow(clippy::cast_precision_loss)] // seconds since boot fit a double to the nanosecond for centuries
    Some(now.tv_sec() as f64 + now.tv_nsec() as f64 / 1e9)
}

/// This process's start, on the boot clock (the key press, for the host's key-to-screen measurement).
#[must_use]
pub fn this_process_started() -> Option<f64> {
    process_started("self", Path::new("/proc"))
}

/// The request that has File Explorer open `paths`, meant as in the folder `cwd`: the resident process runs in another
/// one.
#[must_use]
pub fn open_request(paths: &[String], cwd: &Path) -> Request {
    let sent: Vec<String> = paths.iter().map(|path| absolute(path, cwd)).collect();
    Request::new("open").with("paths", sent)
}

/// `path` as File Explorer is sent it: a URI (`scheme:…`) or an absolute path unchanged, anything else taken from
/// `cwd`, as a shell user means it.
fn absolute(path: &str, cwd: &Path) -> String {
    let scheme = path.split_once(':').is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if scheme || path.starts_with('/') { path.to_owned() } else { cwd.join(path).display().to_string() }
}

/// Send `request` to the socket at `path` and return the result.
///
/// # Errors
/// [`IpcError::Io`] when the socket cannot be reached or does not answer in time (not running), and
/// [`IpcError::Remote`] when it handled the request and reported a failure.
pub fn call(path: &Path, request: &Request, timeout: Duration) -> Result<Value, IpcError> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let message = json!({"v": PROTOCOL_VERSION, "cmd": request.cmd, "args": request.args});
    stream.write_all(&encode(&message)?)?;
    let reply = receive(&mut stream)?;
    if reply.get("ok") == Some(&Value::Bool(true)) {
        return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
    }
    match reply.get("error") {
        Some(Value::String(message)) => Err(IpcError::Remote(message.clone())),
        _ => Err(IpcError::Remote("request failed".to_owned())),
    }
}

/// A framed success reply.
///
/// # Errors
/// [`IpcError::Protocol`] when the result is larger than a message may be.
pub fn reply_ok(result: &Value) -> Result<Vec<u8>, IpcError> {
    encode(&json!({"ok": true, "result": result}))
}

/// A framed failure reply.
#[must_use]
pub fn reply_error(message: &str) -> Vec<u8> {
    encode(&json!({"ok": false, "error": message})).unwrap_or_default()
}

/// A request handler: the result, or a message saying why it failed (the reply carries `cmd: message`).
pub type Handler = Box<dyn Fn(&Map<String, Value>) -> Result<Value, String>>;

/// The framed reply to one decoded request; a handler's failure becomes an error reply.
#[must_use]
pub fn dispatch<S: std::hash::BuildHasher>(
    raw: &Map<String, Value>,
    handlers: &HashMap<String, Handler, S>,
) -> Vec<u8> {
    let request = match parse_request(raw) {
        Ok(request) => request,
        Err(err) => return reply_error(&err.to_string()),
    };
    let Some(handler) = handlers.get(&request.cmd) else {
        return reply_error(&format!("unknown command {}", pyrepr::string(&request.cmd)));
    };
    match handler(&request.args).as_ref().map(reply_ok) {
        Ok(Ok(reply)) => reply,
        Ok(Err(err)) => reply_error(&err.to_string()),
        Err(message) => reply_error(&format!("{}: {message}", request.cmd)),
    }
}

/// Accept one client on `listener` and answer its request.
///
/// # Errors
/// [`IpcError::Io`] when no client could be accepted.
pub fn answer_one<S: std::hash::BuildHasher>(
    listener: &UnixListener,
    handlers: &HashMap<String, Handler, S>,
) -> Result<(), IpcError> {
    let (mut stream, _) = listener.accept()?;
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    let reply = match receive(&mut stream) {
        Ok(raw) => dispatch(&raw, handlers),
        Err(err) => reply_error(&err.to_string()),
    };
    let _ = stream.write_all(&reply); // the client gave up waiting: nothing else to tell it
    Ok(())
}

/// A listening socket (mode 0600), removed again when dropped.
#[derive(Debug)]
pub struct Listening {
    /// The socket.
    pub listener: UnixListener,
    path: PathBuf,
}

impl Listening {
    /// Listen at `path`. A stale socket left by a crashed process is replaced; a live one (something accepts
    /// connections) is an error, so two copies of a service never run at once.
    ///
    /// The socket is made private with its mode, and lives in `XDG_RUNTIME_DIR`, which is the user's alone (0700),
    /// so no other user can reach it even in the moment before its mode is set.
    ///
    /// # Errors
    /// The path is served by another process, or the socket cannot be created.
    pub fn at(path: &Path) -> io::Result<Self> {
        if path.exists() {
            match UnixStream::connect(path) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("{} is already served by another process", path.display()),
                    ));
                }
                Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                Err(err) => return Err(err),
            }
        }
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE))?;
        Ok(Self { listener, path: path.to_path_buf() })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_paths_are_sent_absolute_and_uris_as_given() {
        let cwd = Path::new("/home/me/work");
        assert_eq!(absolute("Documents", cwd), "/home/me/work/Documents");
        assert_eq!(absolute("./a b/c", cwd), "/home/me/work/./a b/c");
        assert_eq!(absolute("/etc", cwd), "/etc");
        assert_eq!(absolute("file:///tmp/x", cwd), "file:///tmp/x");
        assert_eq!(absolute("trash:///", cwd), "trash:///");
        assert_eq!(absolute("sftp://host/srv", cwd), "sftp://host/srv");
        assert_eq!(absolute(r"C:\home\me", cwd), r"C:\home\me", "File Explorer reads drive letters itself");
        assert_eq!(absolute("1:2", cwd), "/home/me/work/1:2", "a scheme starts with a letter");
        assert_eq!(absolute("a b:c", cwd), "/home/me/work/a b:c", "a scheme has no spaces");
        assert_eq!(
            open_request(&["Pictures".to_owned(), "trash:///".to_owned()], cwd),
            Request::new("open").with("paths", json!(["/home/me/work/Pictures", "trash:///"]))
        );
        assert_eq!(open_request(&[], cwd), Request::new("open").with("paths", json!([])));
    }

    #[test]
    fn messages_are_framed_as_python_frames_them() {
        let framed = encode(&json!({"v": 1, "cmd": "ping", "args": {"q": "café"}})).unwrap();
        let body = br#"{"v":1,"cmd":"ping","args":{"q":"caf\u00e9"}}"#;
        assert_eq!(&framed[..4], &u32::try_from(body.len()).unwrap().to_be_bytes());
        assert_eq!(&framed[4..], body);
    }

    #[test]
    fn requests_are_validated_with_the_reference_messages() {
        let parse = |text: &str| parse_request(&decode_body(text.as_bytes()).unwrap()).map_err(|e| e.to_string());
        assert_eq!(parse(r#"{"v": 1, "cmd": "ping"}"#), Ok(Request::new("ping")));
        assert_eq!(parse(r#"{"v": 2, "cmd": "ping"}"#), Err("unsupported protocol version 2".to_owned()));
        assert_eq!(parse(r#"{"cmd": "ping"}"#), Err("unsupported protocol version None".to_owned()));
        assert_eq!(parse(r#"{"v": "1", "cmd": "x"}"#), Err("unsupported protocol version '1'".to_owned()));
        assert_eq!(parse(r#"{"v": 1, "cmd": ""}"#), Err("request has no command".to_owned()));
        assert_eq!(parse(r#"{"v": 1, "cmd": "x", "args": []}"#), Err("request arguments are not an object".to_owned()));
        assert_eq!(
            decode_body(b"[1]").map_err(|e| e.to_string()).err(),
            Some("message is not a JSON object".to_owned())
        );
    }

    #[test]
    fn a_server_answers_and_a_client_reads_the_answer() {
        let scratch = tempfile::tempdir().unwrap();
        let socket = scratch.path().join("neodesk-test.sock");
        let served = Listening::at(&socket).unwrap();
        assert_eq!(fs::metadata(&socket).unwrap().permissions().mode() & 0o777, SOCKET_MODE);
        assert!(Listening::at(&socket).is_err(), "a live socket is not taken over");
        let answering = std::thread::spawn(move || {
            let mut handlers: HashMap<String, Handler> = HashMap::new();
            handlers.insert("echo".to_owned(), Box::new(|args| Ok(Value::Object(args.clone()))));
            handlers.insert("fail".to_owned(), Box::new(|_| Err("no such light".to_owned())));
            for _ in 0..4 {
                // the first is the takeover probe below, which connects and sends nothing
                answer_one(&served.listener, &handlers).unwrap();
            }
            served
        });
        let echoed = call(&socket, &Request::new("echo").with("x", 1), DEFAULT_TIMEOUT).unwrap();
        assert_eq!(echoed, json!({"x": 1}));
        let failed = call(&socket, &Request::new("fail"), DEFAULT_TIMEOUT).unwrap_err().to_string();
        assert_eq!(failed, "fail: no such light");
        let unknown = call(&socket, &Request::new("nope"), DEFAULT_TIMEOUT).unwrap_err().to_string();
        assert_eq!(unknown, "unknown command 'nope'");
        drop(answering.join().unwrap());
        assert!(!socket.exists(), "the socket goes with the server");
        assert!(call(&socket, &Request::new("echo"), DEFAULT_TIMEOUT).unwrap_err().is_not_running());
        assert!(!IpcError::Remote("fail: no such light".to_owned()).is_not_running());
    }

    #[test]
    fn a_process_start_is_read_from_the_kernel() {
        let scratch = tempfile::tempdir().unwrap();
        fs::create_dir(scratch.path().join("42")).unwrap();
        let fields: Vec<String> = std::iter::once("S".to_owned())
            .chain(std::iter::repeat_n("0".to_owned(), 18))
            .chain(std::iter::once("15000".to_owned()))
            .collect();
        fs::write(scratch.path().join("42/stat"), format!("42 (odd (name) x) {} 7 8\n", fields.join(" "))).unwrap();
        assert_eq!(process_started("42", scratch.path()), Some(150.0));
        assert_eq!(process_started("43", scratch.path()), None);
        assert!(this_process_started().is_some());
    }
}
