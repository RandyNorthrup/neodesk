// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! D-Bus for the desktop's programs (zbus), run on a GLib main loop: the bar's sources and Settings' NetworkManager.
//!
//! zbus reads and writes the buses on its own thread; every call and every signal handler here runs as a task on the
//! calling thread's GLib main context (the thread-default one: GTK's main loop in the bar, Settings' own thread in
//! the desktop process), so the sources keep their state in plain `Rc`/`RefCell` as the Python bar kept it in objects.
//! Calls carry the Python bar's timeouts, and failures read as GDBus wrote them (`GDBus.Error:<name>: <message>`,
//! "Timeout was reached"), so the notifications and messages built from them say the same.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::message::Type as MessageType;
use zbus::{Connection, DynamicType, MatchRule, Message, MessageStream, OwnedVariant, Variant};

use crate::log;

/// What every connection serves from its first moment, so that zbus listens for calls before it reads any message.
mod listening {
    // zbus::interface adds undocumented helpers to the interface type.
    #![allow(missing_docs)] // code the zbus interface macro generates

    pub struct Listening;

    #[zbus::interface(name = "org.neodesk.Listening")]
    impl Listening {}
}

/// Connect to the bus at `address` (`zbus::Address::system()` or `session()`), as zbus does, but for a local socket
/// connected here, from this thread, and with its object server listening from the start.
///
/// zbus starts to listen for calls with the first object that is served, in a task that may have to wait for its
/// turn behind every signal the program begins to follow. Until then it drops calls without an answer, also those to
/// a name the program has already taken. With an object served from the start, the connection never has such a gap.
///
/// zbus connects a socket on a `blocking` pool thread, and that pool keeps its thread for good, waking it every
/// 500 ms to see whether it should end (it never does): the bar would wake twice a second forever. Connecting a local
/// socket does not block, so it is done here and zbus is handed the stream; other transports go through zbus.
///
/// # Errors
/// The address is not valid, or the bus cannot be reached.
pub async fn connect(address: zbus::Result<zbus::Address>) -> zbus::Result<Connection> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixStream};
    use zbus::address::transport::{Transport, UnixSocket};

    let address = address?;
    let stream = match address.transport() {
        Transport::Unix(unix) => match unix.path() {
            UnixSocket::File(path) => Some(UnixStream::connect(path)),
            UnixSocket::Abstract(name) => Some(
                SocketAddr::from_abstract_name(name.as_encoded_bytes()).and_then(|at| UnixStream::connect_addr(&at)),
            ),
            _ => None,
        },
        _ => None,
    };
    let connection = match stream {
        Some(stream) => {
            let stream = stream.map_err(|err| zbus::Error::InputOutput(std::sync::Arc::new(err)))?;
            zbus::connection::Builder::unix_stream(stream)
        }
        None => zbus::connection::Builder::address(address),
    };
    connection.serve_at("/", listening::Listening).build().await
}

/// GDBus's prefix of a remote error's message.
pub const REMOTE_PREFIX: &str = "GDBus.Error:";
/// What GIO says when a call times out.
pub const TIMED_OUT: &str = "Timeout was reached";
/// The bus daemon.
pub const DBUS: &str = "org.freedesktop.DBus";
/// The bus daemon's object.
pub const DBUS_PATH: &str = "/org/freedesktop/DBus";
/// The standard properties interface.
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The standard object manager interface.
pub const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

/// A failed call: the remote error's name (None for a local failure, such as a timeout) and GDBus's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    /// The D-Bus error name, for a remote error.
    pub name: Option<String>,
    /// The message as GDBus gave it to Python (`GDBus.Error:<name>: <description>`).
    pub message: String,
}

impl CallError {
    /// The message without GDBus's `GDBus.Error:<name>: ` prefix (`neodesk.dbus_error.plain`).
    #[must_use]
    pub fn plain(&self) -> String {
        match &self.name {
            Some(name) => {
                let prefix = format!("{REMOTE_PREFIX}{name}: ");
                self.message.strip_prefix(&prefix).unwrap_or(&self.message).to_owned()
            }
            None => self.message.clone(),
        }
    }

    fn timed_out() -> Self {
        Self { name: None, message: TIMED_OUT.to_owned() }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<zbus::Error> for CallError {
    fn from(err: zbus::Error) -> Self {
        match err {
            zbus::Error::MethodError(name, description, _reply) => {
                let description = description.unwrap_or_default();
                Self {
                    message: format!("{REMOTE_PREFIX}{}: {description}", name.as_str()),
                    name: Some(name.to_string()),
                }
            }
            zbus::Error::InputOutput(_) | zbus::Error::Failure(_) => {
                Self { name: None, message: "The connection is closed".to_owned() }
            }
            other => Self { name: None, message: other.to_string() },
        }
    }
}

/// Where a call goes: (bus name, object path, interface, method).
pub type Target<'a> = (&'a str, &'a str, &'a str, &'a str);

/// Call a method and wait for its reply, at most `timeout`.
///
/// # Errors
/// The service answered with an error, did not answer in time, or the bus went away.
pub async fn call<B>(conn: &Connection, target: Target<'_>, body: &B, timeout: Duration) -> Result<Message, CallError>
where
    B: serde::Serialize + DynamicType,
{
    let (name, path, interface, method) = target;
    let reply = conn.call_method(Some(name), path, Some(interface), method, body);
    match glib::future_with_timeout(timeout, reply).await {
        Ok(result) => result.map_err(CallError::from),
        Err(_elapsed) => Err(CallError::timed_out()),
    }
}

/// Call a method that may ask polkit for a password first (`ALLOW_INTERACTIVE_AUTHORIZATION`), at most `timeout`.
///
/// # Errors
/// As [`call`].
pub async fn call_interactive<B>(
    conn: &Connection,
    target: Target<'_>,
    body: &B,
    timeout: Duration,
) -> Result<(), CallError>
where
    B: serde::Serialize + DynamicType,
{
    let (name, path, interface, method) = target;
    let proxy = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(conn)
        .destination(name)
        .path(path)
        .interface(interface)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    let reply = proxy.call_with_flags::<_, _, ()>(method, zbus::proxy::MethodFlags::ALLOW_INTERACTIVE_AUTH, body);
    match glib::future_with_timeout(timeout, reply).await {
        Ok(result) => result.map(|_| ()).map_err(CallError::from),
        Err(_elapsed) => Err(CallError::timed_out()),
    }
}

/// Call a method and read its reply's body as `R`.
///
/// # Errors
/// As [`call`], or the reply is not an `R`.
pub async fn call_for<B, R>(conn: &Connection, target: Target<'_>, body: &B, timeout: Duration) -> Result<R, CallError>
where
    B: serde::Serialize + DynamicType,
    R: for<'de> serde::Deserialize<'de> + zbus::Type,
{
    let reply = call(conn, target, body, timeout).await?;
    Ok(reply.body().deserialize::<R>()?)
}

/// Run `task` on this thread's GLib main context (the thread-default one: the default context on GTK's thread).
pub fn spawn(task: impl Future<Output = ()> + 'static) -> glib::JoinHandle<()> {
    glib::MainContext::ref_thread_default().spawn_local(task)
}

/// Follows signals while it is kept; dropping it stops following.
pub struct Subscription(Option<glib::JoinHandle<()>>);

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// A signal match rule for `interface`'s `member` (each part optional: None matches any).
///
/// A `sender` must be a unique name: zbus compares it with the messages' senders, which are always unique names.
#[must_use]
pub fn rule(
    sender: Option<&str>,
    interface: Option<&str>,
    member: Option<&str>,
    path: Option<&str>,
) -> Option<MatchRule<'static>> {
    let mut builder = MatchRule::builder().msg_type(MessageType::Signal);
    if let Some(sender) = sender {
        builder = builder.sender(sender.to_owned());
    }
    if let Some(interface) = interface {
        builder = builder.interface(interface.to_owned());
    }
    if let Some(member) = member {
        builder = builder.member(member.to_owned());
    }
    if let Some(path) = path {
        builder = builder.path(path.to_owned());
    }
    builder.build().ok()
}

/// A signal match rule for `interface`'s `member` on `path` whose first argument is `arg0`.
#[must_use]
pub fn rule_arg0(interface: &str, member: &str, path: &str, arg0: &str) -> Option<MatchRule<'static>> {
    MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(interface.to_owned())
        .member(member.to_owned())
        .path(path.to_owned())
        .arg(0, arg0.to_owned())
        .build()
        .ok()
}

/// A signal match rule for `interface`'s `member` on any object under `namespace`.
#[must_use]
pub fn rule_in(interface: &str, member: &str, namespace: &str) -> Option<MatchRule<'static>> {
    MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(interface.to_owned())
        .member(member.to_owned())
        .path_namespace(namespace.to_owned())
        .build()
        .ok()
}

/// Call `handler` with every signal `rule` matches, on the main loop, once the bus is listening (then `ready`).
pub fn subscribe(
    conn: &Connection,
    rule: Option<MatchRule<'static>>,
    handler: impl Fn(Message) + 'static,
    ready: impl FnOnce() + 'static,
) -> Subscription {
    let conn = conn.clone();
    Subscription(Some(spawn(async move {
        let Some(rule) = rule else {
            log::warn("NeoDesk could not follow a D-Bus signal: its match rule is not valid");
            return;
        };
        let mut stream = match MessageStream::for_match_rule(rule, &conn, None).await {
            Ok(stream) => stream,
            Err(err) => {
                log::warn(&format!("NeoDesk could not follow a D-Bus signal: {err}"));
                return;
            }
        };
        ready();
        while let Some(message) = stream.next().await {
            if let Ok(message) = message {
                handler(message);
            }
        }
    })))
}

/// A property map (`a{sv}`).
pub type Props = HashMap<String, OwnedVariant>;

/// A boolean property (false when missing or of another type).
#[must_use]
pub fn boolean(props: &Props, name: &str) -> bool {
    props.get(name).is_some_and(|v| matches!(**v, Variant::Bool(true)))
}

/// A string or object path property ("" when missing or of another type).
#[must_use]
pub fn string(props: &Props, name: &str) -> String {
    props.get(name).map_or_else(String::new, |v| value_string(v))
}

/// A string or object path value ("" for any other type).
#[must_use]
pub fn value_string(value: &Variant<'_>) -> String {
    match value {
        Variant::Str(text) => text.to_string(),
        Variant::ObjectPath(path) => path.to_string(),
        Variant::Signature(signature) => signature.to_string(),
        Variant::Variant(inner) => value_string(inner),
        _ => String::new(),
    }
}

/// An integer property of any D-Bus integer type (None when missing or not an integer; a boolean is not one).
#[must_use]
pub fn integer(props: &Props, name: &str) -> Option<i64> {
    props.get(name).and_then(|v| value_integer(v))
}

/// An integer value of any D-Bus integer type.
#[must_use]
pub fn value_integer(value: &Variant<'_>) -> Option<i64> {
    Some(match value {
        Variant::U8(n) => i64::from(*n),
        Variant::I16(n) => i64::from(*n),
        Variant::U16(n) => i64::from(*n),
        Variant::I32(n) => i64::from(*n),
        Variant::U32(n) => i64::from(*n),
        Variant::I64(n) => *n,
        Variant::U64(n) => i64::try_from(*n).ok()?,
        Variant::Variant(inner) => return value_integer(inner),
        _ => return None,
    })
}

/// A number property: an integer or a double (None otherwise; a boolean is not one).
#[must_use]
pub fn number(props: &Props, name: &str) -> Option<f64> {
    props.get(name).and_then(|v| value_number(v))
}

/// A number value: an integer or a double.
#[must_use]
#[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
pub fn value_number(value: &Variant<'_>) -> Option<f64> {
    match value {
        Variant::F64(n) => Some(*n),
        Variant::Variant(inner) => value_number(inner),
        other => value_integer(other).map(|n| n as f64),
    }
}

/// A notification sender: one app's notifications, as `notify-send` sent them.
pub mod notify {
    use std::collections::HashMap;
    use std::time::Duration;

    use zbus::{Connection, OwnedVariant};

    use super::{call, spawn};

    const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
    const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
    const CALL_TIMEOUT: Duration = Duration::from_secs(3);
    /// The notification service decides.
    pub const DEFAULT_TIMEOUT: i32 = -1;

    /// notify-send's -u (the levels the flyouts use).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Urgency {
        /// Low.
        Low = 0,
        /// Critical.
        Critical = 2,
    }

    /// Sends notifications as one app (its name and icon) over the session bus (None: they go nowhere).
    #[derive(Clone)]
    pub struct Notifier {
        session: Option<Connection>,
        app: String,
        icon: String,
    }

    impl Notifier {
        /// Notifications from `app` with `icon`.
        #[must_use]
        pub fn new(session: Option<Connection>, app: &str, icon: &str) -> Self {
            Self { session, app: app.to_owned(), icon: icon.to_owned() }
        }

        /// Show `summary` and `body`; `urgency` None sends no urgency hint, as notify-send without -u.
        pub fn send(&self, summary: &str, body: &str, urgency: Option<Urgency>, timeout_ms: i32) {
            let Some(session) = self.session.clone() else { return };
            let mut hints: HashMap<String, OwnedVariant> = HashMap::new();
            if let Some(urgency) = urgency {
                hints.insert("urgency".to_owned(), OwnedVariant::from(urgency as u8));
            }
            let message = (
                self.app.clone(),
                0_u32,
                self.icon.clone(),
                summary.to_owned(),
                body.to_owned(),
                Vec::<String>::new(),
                hints,
                timeout_ms,
            );
            spawn(async move {
                // Not shown (no notification service): nothing to do, as notify-send failing was ignored.
                let _ = call(
                    &session,
                    (NOTIFICATIONS, NOTIFICATIONS_PATH, NOTIFICATIONS, "Notify"),
                    &message,
                    CALL_TIMEOUT,
                )
                .await;
            });
        }

        /// Show `summary` with no body, urgency or timeout of its own.
        pub fn say(&self, summary: &str) {
            self.send(summary, "", None, DEFAULT_TIMEOUT);
        }
    }
}
