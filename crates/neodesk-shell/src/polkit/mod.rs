// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Polkit authentication agent (`org.freedesktop.PolicyKit1.AuthenticationAgent`).
//!
//! Replaces `hyprpolkitagent`: registers with `polkitd` on the system bus, displays NeoDesk's centered frosted-glass
//! [`modal::PolkitModal`], drives `/usr/lib/polkit-1/polkit-agent-helper-1` (supporting password and `fprintd`
//! Touch ID PAM flows with inline retry), and completes or cancels each D-Bus `BeginAuthentication` call cleanly.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use gio::prelude::*;
use neodesk_services::polkit::{
    self, AGENT_INTERFACE, AGENT_PATH, AGENT_XML, AUTHORITY_INTERFACE, AUTHORITY_PATH, AuthRequest, ERROR_CANCELLED,
    HelperEvent, HelperSession, POLKIT_BUS,
};

pub mod modal;

use modal::{ModalCallbacks, PolkitModal};

const CALL_TIMEOUT_MS: i32 = 5000;
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PKEXEC_BIN: &str = "/usr/bin/pkexec";
const HELPER_BIN: &str = "/usr/lib/neodesk/neodesk-helper";
const KEYRING_HELPER_TIMEOUT: Duration = Duration::from_secs(2);
const KEYRING_POLL_INTERVAL: Duration = Duration::from_millis(20);

fn wait_child_bounded(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(KEYRING_POLL_INTERVAL),
        }
    }
}

fn spawn_keyring_helper_async(action: &'static str, stdin_secret: Option<String>) {
    if !Path::new(PKEXEC_BIN).is_file() || !Path::new(HELPER_BIN).is_file() {
        return;
    }
    std::thread::spawn(move || {
        let mut cmd = Command::new(PKEXEC_BIN);
        cmd.arg(HELPER_BIN)
            .arg(action)
            .stdin(if stdin_secret.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        if let Some(secret) = stdin_secret
            && let Some(mut stdin) = child.stdin.take()
        {
            let _ = stdin.write_all(secret.as_bytes());
        }
        wait_child_bounded(&mut child, KEYRING_HELPER_TIMEOUT);
    });
}

/// On desktop session startup, silently unlock `login.keyring` (and optional `KWallet`) via
/// `neodesk-helper keyring-unlock` if the Secret Service reports it is still locked (e.g.
/// after a fast-boot socket activation race during Touch ID or PIN login).
pub fn ensure_session_keyring_unlocked_async() {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return;
    };
    let control_sock = PathBuf::from(runtime_dir).join("keyring").join("control");
    if !control_sock.exists() || !Path::new(PKEXEC_BIN).is_file() || !Path::new(HELPER_BIN).is_file() {
        return;
    }
    std::thread::spawn(move || {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return;
        };
        let params =
            glib::Variant::tuple_from_iter(["org.freedesktop.Secret.Collection".to_variant(), "Locked".to_variant()]);
        let Ok(reply) = bus.call_sync(
            Some("org.freedesktop.secrets"),
            "/org/freedesktop/secrets/collection/login",
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&params),
            Some(glib::VariantTy::new("(v)").unwrap_or(glib::VariantTy::TUPLE)),
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
        ) else {
            return;
        };
        let locked = reply.child_value(0).get::<glib::Variant>().and_then(|v| v.get::<bool>()).unwrap_or(false);
        if locked {
            spawn_keyring_helper_async("keyring-unlock", None);
        }
    });
}

struct PendingAuth {
    request: AuthRequest,
    invocation: gio::DBusMethodInvocation,
}

struct ActiveAuth {
    pending: PendingAuth,
    identity_index: usize,
    helper: Option<HelperSession>,
    attempt: u64,
    last_secret: Option<String>,
}

struct Inner {
    bus: gio::DBusConnection,
    helper_path: PathBuf,
    subject: glib::Variant,
    locale: String,
    modal: PolkitModal,
    queue: RefCell<VecDeque<PendingAuth>>,
    active: RefCell<Option<ActiveAuth>>,
    next_attempt: Cell<u64>,
    _registration: gio::RegistrationId,
    _name_sub: gio::SignalSubscription,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(active) = self.active.borrow_mut().take() {
            if let Some(helper) = active.helper {
                helper.cancel();
            }
            active.pending.invocation.return_dbus_error(ERROR_CANCELLED, "NeoDesk authentication agent stopped");
        }
        while let Some(pending) = self.queue.borrow_mut().pop_front() {
            pending.invocation.return_dbus_error(ERROR_CANCELLED, "NeoDesk authentication agent stopped");
        }
        self.modal.hide();
        let _ = self.bus.call_sync(
            Some(POLKIT_BUS),
            AUTHORITY_PATH,
            AUTHORITY_INTERFACE,
            "UnregisterAuthenticationAgent",
            Some(&polkit::unregister_params(&self.subject, AGENT_PATH)),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
        );
    }
}

/// Resident Polkit authentication agent registered with `polkitd` on the system bus.
#[derive(Clone)]
pub struct PolkitAgent {
    inner: Rc<Inner>,
}

impl PolkitAgent {
    /// Start the Polkit authentication agent on `bus`, using `helper_path` (in production: `polkit::default_helper_path()`).
    ///
    /// # Errors
    /// Returns an error if the D-Bus object cannot be exported on `bus`.
    pub fn start(bus: gio::DBusConnection, helper_path: PathBuf) -> Result<Self, glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(AGENT_XML)?;
        let iface = node
            .lookup_interface(AGENT_INTERFACE)
            .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::InvalidData, "missing polkit agent interface"))?;

        let slot: Rc<RefCell<Weak<Inner>>> = Rc::new(RefCell::new(Weak::new()));

        let callbacks = {
            let s_submit = Rc::clone(&slot);
            let s_cancel = Rc::clone(&slot);
            let s_select = Rc::clone(&slot);
            ModalCallbacks {
                on_submit: Rc::new(move |response| {
                    if let Some(agent) = upgrade_slot(&s_submit) {
                        agent.submit_response(&response);
                    }
                }),
                on_cancel: Rc::new(move || {
                    if let Some(agent) = upgrade_slot(&s_cancel) {
                        agent.cancel_active("Authentication cancelled by user");
                    }
                }),
                on_select_identity: Rc::new(move |index| {
                    if let Some(agent) = upgrade_slot(&s_select) {
                        agent.select_identity(index);
                    }
                }),
            }
        };

        let modal = PolkitModal::new(callbacks);
        let call_slot = Rc::clone(&slot);
        let registration = bus
            .register_object(AGENT_PATH, &iface)
            .method_call(move |_, _, _, _, method, params, invocation| {
                if let Some(agent) = upgrade_slot(&call_slot) {
                    agent.handle_call(method, &params, invocation);
                } else {
                    invocation.return_dbus_error(ERROR_CANCELLED, "NeoDesk authentication agent is shutting down");
                }
            })
            .build()?;

        let session_id = polkit::resolve_session_id();
        let subject =
            polkit::build_subject(session_id.as_deref(), std::process::id(), polkit::current_process_start_time());
        let locale = std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".to_owned());

        let watch_slot = Rc::clone(&slot);
        let name_sub = bus.subscribe_to_signal(
            Some(DBUS_NAME),
            Some(DBUS_NAME),
            Some("NameOwnerChanged"),
            Some(DBUS_PATH),
            Some(POLKIT_BUS),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some(new_owner) = signal.parameters.child_value(2).get::<String>()
                    && !new_owner.is_empty()
                    && let Some(agent) = upgrade_slot(&watch_slot)
                {
                    agent.register_with_authority();
                }
            },
        );

        let inner = Rc::new(Inner {
            bus,
            helper_path,
            subject,
            locale,
            modal,
            queue: RefCell::new(VecDeque::new()),
            active: RefCell::new(None),
            next_attempt: Cell::new(1),
            _registration: registration,
            _name_sub: name_sub,
        });
        *slot.borrow_mut() = Rc::downgrade(&inner);

        let agent = Self { inner };
        agent.register_with_authority();
        Ok(agent)
    }

    /// The underlying modal window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.modal.window()
    }

    fn register_with_authority(&self) {
        let params = polkit::register_params(&self.inner.subject, &self.inner.locale, AGENT_PATH);
        self.inner.bus.call(
            Some(POLKIT_BUS),
            AUTHORITY_PATH,
            AUTHORITY_INTERFACE,
            "RegisterAuthenticationAgent",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
            |result| {
                if let Err(err) = result {
                    glib::g_warning!(
                        "neodesk-shell",
                        "could not register polkit authentication agent (is polkitd running?): {}",
                        err.message()
                    );
                }
            },
        );
    }

    fn handle_call(&self, method: &str, params: &glib::Variant, invocation: gio::DBusMethodInvocation) {
        match method {
            "BeginAuthentication" => match polkit::parse_begin_authentication(params, &polkit::resolve_uid) {
                Ok(request) => {
                    let idle = {
                        let mut queue = self.inner.queue.borrow_mut();
                        queue.push_back(PendingAuth { request, invocation });
                        self.inner.active.borrow().is_none()
                    };
                    if idle {
                        self.start_next();
                    }
                }
                Err(err) => {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, &err);
                }
            },
            "CancelAuthentication" => {
                if let Some(cookie) = params.child_value(0).get::<String>() {
                    self.cancel_cookie(&cookie);
                }
                invocation.return_value(None);
            }
            _ => {
                invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown method");
            }
        }
    }

    fn start_next(&self) {
        let Some(pending) = self.inner.queue.borrow_mut().pop_front() else { return };
        let identity_index = polkit::select_default_identity(&pending.request.identities, polkit::current_uid());
        let attempt = self.bump_attempt();
        self.inner.modal.show(&pending.request, identity_index);
        self.inner.active.replace(Some(ActiveAuth {
            pending,
            identity_index,
            helper: None,
            attempt,
            last_secret: None,
        }));
        self.spawn_helper_for_active();
    }

    fn spawn_helper_for_active(&self) {
        let Some((username, cookie, attempt)) = self.inner.active.borrow().as_ref().and_then(|active| {
            let ident = active.pending.request.identities.get(active.identity_index)?;
            Some((ident.username.clone(), active.pending.request.cookie.clone(), active.attempt))
        }) else {
            return;
        };

        let (tx, mut rx) = futures_channel::mpsc::unbounded::<HelperEvent>();
        let started = HelperSession::start(&self.inner.helper_path, &username, &cookie, move |event| {
            let _ = tx.unbounded_send(event);
        });

        match started {
            Ok(session) => {
                if let Some(active) = self.inner.active.borrow_mut().as_mut()
                    && active.attempt == attempt
                {
                    active.helper = Some(session);
                    let weak = Rc::downgrade(&self.inner);
                    glib::spawn_future_local(async move {
                        while let Some(event) = rx.next().await {
                            let Some(inner) = weak.upgrade() else { break };
                            Self { inner }.handle_helper_event(attempt, event);
                        }
                    });
                } else {
                    session.cancel();
                }
            }
            Err(err) => {
                self.inner.modal.show_error(&err);
            }
        }
    }

    fn handle_helper_event(&self, attempt: u64, event: HelperEvent) {
        let matches_active = self.inner.active.borrow().as_ref().is_some_and(|a| a.attempt == attempt);
        if !matches_active {
            return;
        }
        match event {
            HelperEvent::Success => {
                let completed = self.inner.active.borrow_mut().take();
                self.inner.modal.hide();
                if let Some(mut active) = completed {
                    if let Some(secret) = active.last_secret.take()
                        && self.inner.helper_path == polkit::default_helper_path()
                    {
                        spawn_keyring_helper_async("keyring-seal", Some(secret));
                    }
                    if let Some(helper) = active.helper {
                        helper.cancel();
                    }
                    active.pending.invocation.return_value(None);
                }
                self.start_next();
            }
            HelperEvent::Failure => {
                self.inner.modal.apply_event(&HelperEvent::Failure);
                let next_attempt = self.bump_attempt();
                if let Some(active) = self.inner.active.borrow_mut().as_mut() {
                    active.last_secret = None;
                    if let Some(old) = active.helper.take() {
                        old.cancel();
                    }
                    active.attempt = next_attempt;
                }
                self.spawn_helper_for_active();
            }
            other => {
                self.inner.modal.apply_event(&other);
            }
        }
    }

    fn submit_response(&self, response: &str) {
        let result = self.inner.active.borrow_mut().as_mut().and_then(|a| {
            let is_self = a
                .pending
                .request
                .identities
                .get(a.identity_index)
                .is_some_and(|ident| ident.uid == polkit::current_uid());
            a.last_secret = if is_self && !response.is_empty() { Some(response.to_owned()) } else { None };
            a.helper.as_ref().map(|h| h.respond(response))
        });
        if let Some(Err(err)) = result {
            self.inner.modal.show_error(&err);
        }
    }

    fn select_identity(&self, index: usize) {
        let next_attempt = self.bump_attempt();
        let changed = {
            let mut active_guard = self.inner.active.borrow_mut();
            let Some(active) = active_guard.as_mut() else { return };
            if index >= active.pending.request.identities.len() || active.identity_index == index {
                false
            } else {
                if let Some(old) = active.helper.take() {
                    old.cancel();
                }
                active.last_secret = None;
                active.identity_index = index;
                active.attempt = next_attempt;
                true
            }
        };
        if changed {
            self.spawn_helper_for_active();
        }
    }

    fn cancel_active(&self, reason: &str) {
        let cancelled = self.inner.active.borrow_mut().take();
        self.inner.modal.hide();
        if let Some(active) = cancelled {
            if let Some(helper) = active.helper {
                helper.cancel();
            }
            active.pending.invocation.return_dbus_error(ERROR_CANCELLED, reason);
        }
        self.start_next();
    }

    fn cancel_cookie(&self, cookie: &str) {
        let is_active = self.inner.active.borrow().as_ref().is_some_and(|a| a.pending.request.cookie == cookie);
        if is_active {
            self.cancel_active("Authentication cancelled by authority");
            return;
        }
        let mut queue = self.inner.queue.borrow_mut();
        let mut kept = VecDeque::with_capacity(queue.len());
        while let Some(item) = queue.pop_front() {
            if item.request.cookie == cookie {
                item.invocation.return_dbus_error(ERROR_CANCELLED, "Authentication cancelled by authority");
            } else {
                kept.push_back(item);
            }
        }
        *queue = kept;
    }

    fn bump_attempt(&self) -> u64 {
        let next = self.inner.next_attempt.get();
        self.inner.next_attempt.set(next.wrapping_add(1).max(1));
        next
    }
}

fn upgrade_slot(slot: &Rc<RefCell<Weak<Inner>>>) -> Option<PolkitAgent> {
    slot.borrow().upgrade().map(|inner| PolkitAgent { inner })
}
