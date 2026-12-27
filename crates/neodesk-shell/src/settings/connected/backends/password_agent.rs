// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NetworkManager secret agent: asks for Wi-Fi and VPN passwords in NeoDesk's prompt
//! (`neodesk.settings.backends.password_agent`).
//!
//! NetworkManager asks its agents first without allowing a prompt (answered from the login keyring only), then with
//! one. With "Save password" on, the secret is stored in the keyring (Secret Service, the same schema nm-applet uses,
//! so other tools see it) and the connection marks it agent-owned; with it off the connection asks every time.
//! Requests are answered asynchronously, after the prompt: the agent never holds up Settings' thread.
//!
//! The agent is the D-Bus object libnm's `NMSecretAgentOld` exports, registered with NetworkManager's agent manager
//! as libnm registers it, and again whenever NetworkManager restarts (libnm's `auto-register`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gio::prelude::*;
use neodesk_services::nm::{self, Nm};
use zbus::OwnedVariant;

use crate::settings::context::{Desktop, OnAnswer};
use crate::settings::view::{Answer, FieldView, QuestionId, QuestionView};

/// How the agent names itself to NetworkManager.
pub const IDENTIFIER: &str = "org.neodesk.password-agent";
/// Where libnm exports an agent.
pub const AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
/// The agent's interface.
pub const AGENT_INTERFACE: &str = "org.freedesktop.NetworkManager.SecretAgent";
/// NetworkManager's agent manager.
pub const AGENT_MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
/// The agent manager's object.
pub const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
/// `NM_SECRET_AGENT_CAPABILITY_VPN_HINTS`.
pub const VPN_HINTS: u32 = 0x1;
/// The account NetworkManager runs as: libnm's agent registers only with a NetworkManager whose bus name is owned
/// by root ("Not validated as NetworkManager service" otherwise), and so answers no one else.
pub const NETWORK_MANAGER_UID: u32 = 0;
/// The keyring schema nm-applet uses.
pub const KEYRING_SCHEMA: &str = "org.freedesktop.NetworkManager.Connection";
/// The Wi-Fi security setting.
pub const WIFI_SECURITY: &str = "802-11-wireless-security";
/// The Enterprise 802.1X setting.
pub const DOT1X: &str = "802-1x";
/// The VPN setting.
pub const VPN: &str = "vpn";
/// `NM_SECRET_AGENT_GET_SECRETS_FLAG_ALLOW_INTERACTION`.
pub const ALLOW_INTERACTION: u32 = 0x1;
/// `NM_SECRET_AGENT_GET_SECRETS_FLAG_REQUEST_NEW`.
pub const REQUEST_NEW: u32 = 0x2;
/// `NM_SETTING_SECRET_FLAG_AGENT_OWNED`.
pub const AGENT_OWNED: u32 = 0x1;
/// `NM_SETTING_SECRET_FLAG_NOT_SAVED`.
pub const NOT_SAVED: u32 = 0x2;
/// `NM_SETTING_SECRET_FLAG_NOT_REQUIRED`.
pub const NOT_REQUIRED: i64 = 0x4;
/// Field labels shown in the prompt, by secret key.
pub const LABELS: [(&str, &str); 5] = [
    ("password", "Password"),
    ("psk", "Password"),
    ("cert-pass", "Certificate password"),
    ("private-key-password", "Private key password"),
    ("challenge-response", "Code"),
];
/// How long registering may take.
const REGISTER_TIMEOUT_MS: i32 = 25_000;
/// The agent's interface, as libnm exports it.
pub const AGENT_XML: &str = r#"
<node><interface name="org.freedesktop.NetworkManager.SecretAgent">
  <method name="GetSecrets">
    <arg name="connection" type="a{sa{sv}}" direction="in"/>
    <arg name="connection_path" type="o" direction="in"/>
    <arg name="setting_name" type="s" direction="in"/>
    <arg name="hints" type="as" direction="in"/>
    <arg name="flags" type="u" direction="in"/>
    <arg name="secrets" type="a{sa{sv}}" direction="out"/>
  </method>
  <method name="CancelGetSecrets">
    <arg name="connection_path" type="o" direction="in"/>
    <arg name="setting_name" type="s" direction="in"/>
  </method>
  <method name="SaveSecrets">
    <arg name="connection" type="a{sa{sv}}" direction="in"/>
    <arg name="connection_path" type="o" direction="in"/>
  </method>
  <method name="DeleteSecrets">
    <arg name="connection" type="a{sa{sv}}" direction="in"/>
    <arg name="connection_path" type="o" direction="in"/>
  </method>
</interface></node>
"#;

/// The secret-agent errors NetworkManager understands (`NMSecretAgentError`, by their D-Bus names).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentError {
    /// The caller is not NetworkManager.
    PermissionDenied,
    /// The user dismissed the prompt.
    UserCanceled,
    /// NetworkManager withdrew the request.
    AgentCanceled,
    /// The agent has no secrets for it.
    NoSecrets,
}

impl AgentError {
    /// Its D-Bus error name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::PermissionDenied => "org.freedesktop.NetworkManager.SecretAgent.PermissionDenied",
            Self::UserCanceled => "org.freedesktop.NetworkManager.SecretAgent.UserCanceled",
            Self::AgentCanceled => "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled",
            Self::NoSecrets => "org.freedesktop.NetworkManager.SecretAgent.NoSecrets",
        }
    }
}

/// What the agent reads of a connection NetworkManager sends.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Connection {
    /// connection.id.
    pub id: String,
    /// connection.uuid.
    pub uuid: String,
    /// The VPN setting's data items (None: no VPN setting).
    pub vpn_data: Option<Vec<(String, String)>>,
    /// The VPN setting's secrets.
    pub vpn_secrets: Vec<(String, String)>,
    /// The Wi-Fi security's key management (None: no security setting; "" without one).
    pub key_mgmt: Option<String>,
}

/// The value inside a `v`.
fn inner(value: &glib::Variant) -> glib::Variant {
    if value.type_() == glib::VariantTy::VARIANT {
        value.as_variant().unwrap_or_else(|| value.clone())
    } else {
        value.clone()
    }
}

fn pairs(dict: &glib::Variant) -> Vec<(String, glib::Variant)> {
    dict.iter()
        .filter_map(|entry| Some((entry.try_child_value(0)?.str()?.to_owned(), inner(&entry.try_child_value(1)?))))
        .collect()
}

fn strings(dict: &glib::Variant) -> Vec<(String, String)> {
    pairs(dict).into_iter().filter_map(|(k, v)| Some((k, v.str()?.to_owned()))).collect()
}

impl Connection {
    /// The parts of an `a{sa{sv}}` the agent reads.
    #[must_use]
    pub fn from_variant(settings: &glib::Variant) -> Self {
        let mut connection = Self::default();
        for (name, props) in pairs(settings) {
            let props = pairs(&props);
            let get = |key: &str| props.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
            let text = |key: &str| get(key).and_then(|v| v.str().map(str::to_owned));
            match name.as_str() {
                "connection" => {
                    connection.id = text("id").unwrap_or_default();
                    connection.uuid = text("uuid").unwrap_or_default();
                }
                VPN => {
                    connection.vpn_data = Some(get("data").map_or_default(|d| strings(&d)));
                    connection.vpn_secrets = get("secrets").map_or_default(|s| strings(&s));
                }
                WIFI_SECURITY => connection.key_mgmt = Some(text("key-mgmt").unwrap_or_default()),
                _ => {}
            }
        }
        connection
    }

    fn data_item(&self, key: &str) -> Option<&str> {
        self.vpn_data.as_ref()?.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// A VPN secret's flags (`int(vpn.get_data_item(f"{key}-flags") or 0)`; a value that is not a number counts as
    /// none: the Python agent raised there and never answered).
    #[must_use]
    pub fn secret_flags(&self, key: &str) -> i64 {
        self.data_item(&format!("{key}-flags"))
            .filter(|text| !text.is_empty())
            .and_then(|text| neodesk_core::pyvalue::to_int(&serde_json::Value::String(text.to_owned())).ok())
            .unwrap_or(0)
    }
}

/// (secret keys to ask for, message from the VPN plugin); no keys means this agent cannot help.
#[must_use]
pub fn needed(connection: &Connection, setting_name: &str, hints: &[String]) -> (Vec<String>, String) {
    if setting_name == VPN {
        let message = hints
            .iter()
            .find(|h| h.starts_with("x-vpn-message:"))
            .and_then(|h| h.split_once(':').map(|(_, m)| m.to_owned()))
            .unwrap_or_default();
        let mut keys: Vec<String> = hints.iter().filter(|h| !h.starts_with("x-")).cloned().collect();
        if keys.is_empty() {
            let kind = connection.data_item("connection-type").filter(|k| !k.is_empty()).unwrap_or("password");
            if kind.contains("password") {
                keys = vec!["password".to_owned()];
            }
        }
        keys.retain(|k| connection.secret_flags(k) & NOT_REQUIRED == 0);
        return (keys, message);
    }
    if setting_name == WIFI_SECURITY && matches!(connection.key_mgmt.as_deref(), Some("wpa-psk" | "sae")) {
        return (vec!["psk".to_owned()], String::new());
    }
    if setting_name == DOT1X && connection.key_mgmt.as_deref() == Some("wpa-eap") {
        let mut keys: Vec<String> = hints.iter().filter(|h| !h.starts_with("x-")).cloned().collect();
        if keys.is_empty() {
            keys.push("password".to_owned());
        }
        return (keys, String::new());
    }
    (Vec::new(), String::new())
}

fn string_dict(values: &[(String, String)]) -> glib::Variant {
    glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("{ss}").unwrap_or(glib::VariantTy::DICT_ENTRY),
        values.iter().map(|(k, v)| glib::variant::DictEntry::new(k.as_str(), v.as_str()).to_variant()),
    )
}

fn variant_dict(values: Vec<(String, glib::Variant)>) -> glib::Variant {
    glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("{sv}").unwrap_or(glib::VariantTy::DICT_ENTRY),
        values.into_iter().map(|(k, v)| glib::variant::DictEntry::new(k, v).to_variant()),
    )
}

/// The `a{sa{sv}}` NetworkManager expects back.
#[must_use]
pub fn secrets_variant(setting_name: &str, values: &[(String, String)]) -> glib::Variant {
    let inner: Vec<(String, glib::Variant)> = if setting_name == VPN {
        vec![("secrets".to_owned(), string_dict(values))]
    } else {
        values.iter().map(|(k, v)| (k.clone(), v.to_variant())).collect()
    };
    glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("{sa{sv}}").unwrap_or(glib::VariantTy::DICT_ENTRY),
        [glib::Variant::from_dict_entry(&setting_name.to_variant(), &variant_dict(inner))],
    )
}

/// Network secrets kept somewhere (the login keyring; tests pass a fake).
pub trait SecretStore {
    /// A saved secret, or None.
    fn get(&self, uuid: &str, setting: &str, key: &str) -> Option<String>;
    /// Save a secret.
    ///
    /// # Errors
    /// The keyring refused (its message).
    fn put(&self, uuid: &str, setting: &str, key: &str, value: &str, label: &str) -> Result<(), String>;
    /// Forget secrets of a connection (optionally one setting/key).
    fn clear(&self, uuid: &str, setting: Option<&str>, key: Option<&str>);
}

/// Network secrets in the Secret Service (login keyring), with nm-applet's schema.
pub struct Keyring {
    schema: libsecret::Schema,
}

impl Default for Keyring {
    fn default() -> Self {
        let string = libsecret::SchemaAttributeType::String;
        let attributes: HashMap<&str, libsecret::SchemaAttributeType> =
            [("connection-uuid", string), ("setting-name", string), ("setting-key", string)].into_iter().collect();
        Self { schema: libsecret::Schema::new(KEYRING_SCHEMA, libsecret::SchemaFlags::DONT_MATCH_NAME, attributes) }
    }
}

fn attributes<'a>(uuid: &'a str, setting: &'a str, key: &'a str) -> HashMap<&'a str, &'a str> {
    [("connection-uuid", uuid), ("setting-name", setting), ("setting-key", key)].into_iter().collect()
}

impl SecretStore for Keyring {
    fn get(&self, uuid: &str, setting: &str, key: &str) -> Option<String> {
        libsecret::password_lookup_sync(Some(&self.schema), attributes(uuid, setting, key), gio::Cancellable::NONE)
            .ok()
            .flatten()
            .map(|v| v.to_string())
            .filter(|v| !v.is_empty())
    }

    fn put(&self, uuid: &str, setting: &str, key: &str, value: &str, label: &str) -> Result<(), String> {
        libsecret::password_store_sync(
            Some(&self.schema),
            attributes(uuid, setting, key),
            Some(libsecret::COLLECTION_DEFAULT.as_str()),
            label,
            value,
            gio::Cancellable::NONE,
        )
        .map_err(|err| err.message().to_owned())
    }

    fn clear(&self, uuid: &str, setting: Option<&str>, key: Option<&str>) {
        let mut query: HashMap<&str, &str> = [("connection-uuid", uuid)].into_iter().collect();
        if let Some(setting) = setting.filter(|s| !s.is_empty()) {
            query.insert("setting-name", setting);
        }
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            query.insert("setting-key", key);
        }
        let _ = libsecret::password_clear_sync(Some(&self.schema), query, gio::Cancellable::NONE); // nothing saved
    }
}

/// How a request is answered: the secrets, or an error NetworkManager understands.
pub type Reply = Box<dyn FnOnce(Result<glib::Variant, (AgentError, String)>)>;

/// One `GetSecrets` call waiting for an answer.
pub struct Request {
    /// The connection NetworkManager sent.
    pub connection: Connection,
    /// Its object path.
    pub path: String,
    /// The setting whose secrets are asked for.
    pub setting_name: String,
    /// The VPN plugin's hints.
    pub hints: Vec<String>,
    /// `NMSecretAgentGetSecretsFlags`.
    pub flags: u32,
    reply: RefCell<Option<Reply>>,
    question: Cell<Option<QuestionId>>,
}

impl Request {
    /// A request answered through `reply`.
    #[must_use]
    pub fn new(
        connection: Connection,
        path: &str,
        setting_name: &str,
        hints: Vec<String>,
        flags: u32,
        reply: Reply,
    ) -> Rc<Self> {
        Rc::new(Self {
            connection,
            path: path.to_owned(),
            setting_name: setting_name.to_owned(),
            hints,
            flags,
            reply: RefCell::new(Some(reply)),
            question: Cell::new(None),
        })
    }

    /// Answer NetworkManager exactly once.
    pub fn reply(&self, answer: Result<glib::Variant, (AgentError, String)>) {
        let reply = self.reply.borrow_mut().take();
        if let Some(reply) = reply {
            reply(answer);
        }
    }

    fn fail(&self, error: AgentError, message: &str) {
        self.reply(Err((error, message.to_owned())));
    }
}

/// Shows a prompt; its answer goes to the callback (the desktop's prompt; tests record).
pub type Ask = Rc<dyn Fn(QuestionView, OnAnswer) -> QuestionId>;
/// Records on the connection whether its secrets are saved by this agent or asked every time.
pub type SaveFlags = Rc<dyn Fn(&Request, &[String], bool)>;

/// Decides how to answer each request: from the keyring, by asking, or with an error.
pub struct Broker {
    ask: Ask,
    withdraw: Rc<dyn Fn(QuestionId)>,
    keyring: Rc<dyn SecretStore>,
    save_flags: SaveFlags,
    report: Rc<dyn Fn(&str)>,
    pending: RefCell<Vec<Rc<Request>>>,
    this: Weak<Self>,
}

impl Broker {
    /// `ask`/`withdraw` show and drop prompts; `save_flags` records saved/ask-every-time on the connection;
    /// `report` tells the user what went wrong after the fact.
    #[must_use]
    pub fn new(
        ask: Ask,
        withdraw: Rc<dyn Fn(QuestionId)>,
        keyring: Rc<dyn SecretStore>,
        save_flags: SaveFlags,
        report: Rc<dyn Fn(&str)>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|this| Self {
            ask,
            withdraw,
            keyring,
            save_flags,
            report,
            pending: RefCell::new(Vec::new()),
            this: this.clone(),
        })
    }

    /// The requests waiting for the user.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.borrow().len()
    }

    /// Answer `request` now or after the user answers the prompt.
    pub fn handle(&self, request: &Rc<Request>) {
        let (keys, message) = needed(&request.connection, &request.setting_name, &request.hints);
        let uuid = request.connection.uuid.clone();
        let interactive = request.flags & ALLOW_INTERACTION != 0;
        let request_new = request.flags & REQUEST_NEW != 0;
        if keys.is_empty() {
            request.fail(AgentError::NoSecrets, "nothing this agent can ask");
            return;
        }
        if !request_new {
            let saved: Vec<Option<String>> =
                keys.iter().map(|k| self.keyring.get(&uuid, &request.setting_name, k)).collect();
            if saved.iter().all(Option::is_some) {
                let values: Vec<(String, String)> =
                    keys.iter().cloned().zip(saved.into_iter().map(Option::unwrap_or_default)).collect();
                request.reply(Ok(secrets_variant(&request.setting_name, &values)));
                return;
            }
        }
        if !interactive {
            request.fail(AgentError::NoSecrets, "not saved");
            return;
        }
        let kind = if request.setting_name == VPN { "VPN" } else { "Wi-Fi" };
        let detail = if request_new { "The password was not accepted. " } else { "" };
        let shown = if message.is_empty() { format!("{kind}: enter the password to connect") } else { message };
        let fields = keys
            .iter()
            .map(|k| FieldView {
                key: k.clone(),
                label: LABELS.iter().find(|(key, _)| key == k).map_or(k.as_str(), |(_, l)| l).to_owned(),
                secret: true,
                value: String::new(),
            })
            .collect();
        let view = QuestionView {
            title: request.connection.id.clone(),
            message: format!("{detail}{shown}"),
            fields,
            confirm_label: "Connect".to_owned(),
            remember_label: Some("Save password".to_owned()),
        };
        self.pending.borrow_mut().push(Rc::clone(request));
        // the prompt holds the broker until it is answered, as the Python prompt's callback held it
        let (broker, answered) = (self.this.upgrade(), Rc::clone(request));
        let id = (self.ask)(
            view,
            Box::new(move |answer| {
                if let Some(broker) = broker {
                    broker.answered(&answered, &keys, answer);
                }
            }),
        );
        request.question.set(Some(id));
    }

    fn answered(&self, request: &Rc<Request>, keys: &[String], answer: Option<Answer>) {
        self.pending.borrow_mut().retain(|r| !Rc::ptr_eq(r, request));
        let Some(answer) = answer else {
            request.fail(AgentError::UserCanceled, "dismissed");
            return;
        };
        let (uuid, name) = (&request.connection.uuid, &request.connection.id);
        for key in keys {
            if answer.remember {
                let label = format!("Network secret for {name}/{}/{key}", request.setting_name);
                if let Err(err) = self.keyring.put(uuid, &request.setting_name, key, &answer.value(key), &label) {
                    (self.report)(&format!("The password for {name} could not be saved: {err}"));
                }
            } else {
                self.keyring.clear(uuid, Some(&request.setting_name), Some(key));
            }
        }
        (self.save_flags)(request, keys, answer.remember);
        let values: Vec<(String, String)> = keys.iter().map(|k| (k.clone(), answer.value(k))).collect();
        request.reply(Ok(secrets_variant(&request.setting_name, &values)));
    }

    /// NetworkManager withdrew a request.
    pub fn cancel(&self, path: &str, setting_name: &str) {
        let cancelled: Vec<Rc<Request>> = {
            let mut pending = self.pending.borrow_mut();
            let (gone, kept): (Vec<_>, Vec<_>) =
                pending.drain(..).partition(|r| r.path == path && r.setting_name == setting_name);
            *pending = kept;
            gone
        };
        for request in cancelled {
            if let Some(id) = request.question.get() {
                (self.withdraw)(id);
            }
            request.fail(AgentError::AgentCanceled, "cancelled by NetworkManager");
        }
    }

    /// Keep agent-owned VPN secrets another tool set (`SaveSecrets`).
    pub fn save_secrets(&self, connection: &Connection) {
        if connection.vpn_data.is_none() {
            return;
        }
        let mut keys: Vec<&(String, String)> = connection.vpn_secrets.iter().collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        for (key, value) in keys {
            if !value.is_empty() && connection.secret_flags(key) == i64::from(AGENT_OWNED) {
                let label = format!("Network secret for {}/vpn/{key}", connection.id);
                if let Err(err) = self.keyring.put(&connection.uuid, VPN, key, value, &label) {
                    (self.report)(&format!("The password for {} could not be saved: {err}", connection.id));
                }
            }
        }
    }

    /// Forget a deleted connection's secrets (`DeleteSecrets`).
    pub fn delete_secrets(&self, connection: &Connection) {
        self.keyring.clear(&connection.uuid, None, None);
    }
}

/// The settings that record how a connection keeps its secrets: the VPN's `<key>-flags` data items, or Wi-Fi's
/// `psk-flags` (`save_flags`).
#[must_use]
pub fn flagged(settings: &nm::Settings, setting_name: &str, keys: &[String], saved: bool) -> nm::Settings {
    let flag = if saved { AGENT_OWNED } else { NOT_SAVED };
    let mut edited = settings.clone();
    if setting_name == VPN {
        let vpn = edited.entry(VPN.to_owned()).or_default();
        let mut data: Vec<(String, String)> = vpn
            .get("data")
            .and_then(|d| <HashMap<String, String>>::try_from(d.try_clone().ok()?).ok())
            .map_or_default(|d| d.into_iter().collect());
        for key in keys {
            let name = format!("{key}-flags");
            data.retain(|(k, _)| *k != name);
            data.push((name, flag.to_string()));
        }
        let data: HashMap<String, String> = data.into_iter().collect();
        vpn.insert("data".to_owned(), OwnedVariant::from(data));
    } else if setting_name == DOT1X {
        let dot1x = edited.entry(DOT1X.to_owned()).or_default();
        for key in keys {
            dot1x.insert(format!("{key}-flags"), OwnedVariant::from(flag));
        }
    } else {
        let security = edited.entry(WIFI_SECURITY.to_owned()).or_default();
        security.insert("psk-flags".to_owned(), OwnedVariant::from(flag));
    }
    edited // the cache holds no secrets (NetworkManager's GetSettings leaves them out): none are sent back
}

/// Record on the connection whether its secrets are saved by this agent or asked every time; a failure is reported
/// (the password still works for this attempt; NetworkManager asks again).
pub fn save_flags(nm: &Rc<Nm>, request: &Request, keys: &[String], report: &Rc<dyn Fn(&str)>, saved: bool) {
    let Some(remote) = nm.connection(&request.path) else { return };
    let edited = flagged(&remote.settings, &request.setting_name, keys, saved);
    let (nm, report) = (Rc::clone(nm), Rc::clone(report));
    neodesk_services::dbus::spawn(async move {
        if let Err(err) = nm.update2(&remote.path, edited, super::network::UPDATE2_TO_DISK).await {
            report(&format!("Could not remember how to keep the password for {}: {}", remote.id(), err.plain()));
        }
    });
}

/// The registered agent: answers NetworkManager's calls through its [`Broker`] and registers again whenever
/// NetworkManager (re)starts.
pub struct Agent {
    broker: Rc<Broker>,
    registered: Rc<Cell<bool>>,
    _registration: gio::RegistrationId,
    _watch: gio::WatcherId,
}

impl Agent {
    /// Export the agent on `bus` (the system bus) and register it with NetworkManager, without waiting; a first
    /// registration that fails is reported through `report`. As libnm's agent, it registers only with a
    /// NetworkManager whose bus name is owned by the account `network_manager_uid` ([`NETWORK_MANAGER_UID`]: root);
    /// another owner is not NetworkManager: nothing is registered or reported, and none of its calls is answered.
    ///
    /// # Errors
    /// The object cannot be exported.
    pub fn start(
        bus: &gio::DBusConnection,
        broker: Rc<Broker>,
        report: Rc<dyn Fn(&str)>,
        network_manager_uid: u32,
    ) -> Result<Self, glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(AGENT_XML)?;
        let Some(interface) = node.lookup_interface(AGENT_INTERFACE) else {
            return Err(glib::Error::new(gio::IOErrorEnum::InvalidData, "the agent's interface is missing"));
        };
        let owner: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let (calls, caller) = (Rc::clone(&broker), Rc::clone(&owner));
        let registration = bus
            .register_object(AGENT_PATH, &interface)
            .method_call(move |_, sender, _, _, method, params, invocation| {
                let from_networkmanager = sender.is_some() && sender.map(str::to_owned) == *caller.borrow();
                if !from_networkmanager {
                    invocation.return_dbus_error(
                        AgentError::PermissionDenied.name(),
                        "Request by non-NetworkManager client rejected",
                    );
                    return;
                }
                dispatch(&calls, method, &params, invocation);
            })
            .build()?;
        let registered = Rc::new(Cell::new(false));
        let (first, state) = (Rc::new(Cell::new(true)), Rc::clone(&registered));
        let gone = Rc::clone(&owner);
        let lost = Rc::clone(&registered);
        let appeared: Rc<RefCell<Option<String>>> = Rc::default();
        let vanished = Rc::clone(&appeared);
        let watch = gio::bus_watch_name_on_connection(
            bus,
            nm::NM,
            gio::BusNameWatcherFlags::NONE,
            move |bus, _name, name_owner| {
                appeared.replace(Some(name_owner.to_owned()));
                let (appeared, owner, state, first, report) =
                    (Rc::clone(&appeared), Rc::clone(&owner), Rc::clone(&state), Rc::clone(&first), Rc::clone(&report));
                let (asked, name_owner, on) = (name_owner.to_owned(), name_owner.to_owned(), bus.clone());
                owned_by(&on, &asked, move |uid| {
                    if uid != Some(network_manager_uid) || appeared.borrow().as_deref() != Some(name_owner.as_str()) {
                        return; // not NetworkManager (or gone since): libnm registers with no other owner
                    }
                    owner.replace(Some(name_owner));
                    register(&bus, &state, &first, &report);
                });
            },
            move |_bus, _name| {
                vanished.replace(None);
                gone.replace(None);
                lost.set(false);
            },
        );
        Ok(Self { broker, registered, _registration: registration, _watch: watch })
    }

    /// Whether NetworkManager accepted the registration.
    #[must_use]
    pub fn registered(&self) -> bool {
        self.registered.get()
    }

    /// Its broker.
    #[must_use]
    pub fn broker(&self) -> &Rc<Broker> {
        &self.broker
    }
}

/// Tell `then` the account owning the bus name `name` (None: it cannot be told).
fn owned_by(bus: &gio::DBusConnection, name: &str, then: impl FnOnce(Option<u32>) + 'static) {
    bus.call(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetConnectionUnixUser",
        Some(&(name,).to_variant()),
        glib::VariantTy::new("(u)").ok(),
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        move |result| then(result.ok().and_then(|reply| reply.get::<(u32,)>()).map(|(uid,)| uid)),
    );
}

/// Register with NetworkManager's agent manager (asynchronously: NetworkManager may be slow to answer).
fn register(bus: &gio::DBusConnection, registered: &Rc<Cell<bool>>, first: &Rc<Cell<bool>>, report: &Rc<dyn Fn(&str)>) {
    let (registered, first, report) = (Rc::clone(registered), Rc::clone(first), Rc::clone(report));
    bus.call(
        Some(nm::NM),
        AGENT_MANAGER_PATH,
        AGENT_MANAGER,
        "RegisterWithCapabilities",
        Some(&(IDENTIFIER, VPN_HINTS).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        REGISTER_TIMEOUT_MS,
        gio::Cancellable::NONE,
        move |result| {
            let was_first = first.replace(false);
            match result {
                Ok(_) => registered.set(true),
                Err(err) if was_first => {
                    report(&format!(
                        "Wi-Fi and VPN passwords cannot be asked for: {}",
                        crate::settings::tools::plain(&err)
                    ));
                }
                Err(_) => {} // NetworkManager restarted and refused: it asks no agent then, as with libnm
            }
        },
    );
}

fn dispatch(broker: &Rc<Broker>, method: &str, params: &glib::Variant, invocation: gio::DBusMethodInvocation) {
    let child = |index: usize| params.try_child_value(index);
    let text = |index: usize| child(index).and_then(|v| v.str().map(str::to_owned)).unwrap_or_default();
    match method {
        "GetSecrets" => {
            let connection = child(0).map_or_default(|c| Connection::from_variant(&c));
            let hints = child(3).and_then(|h| h.get::<Vec<String>>()).unwrap_or_default();
            let flags = child(4).and_then(|f| f.get::<u32>()).unwrap_or(0);
            let reply: Reply = Box::new(move |answer| match answer {
                Ok(secrets) => invocation.return_value(Some(&glib::Variant::tuple_from_iter([secrets]))),
                Err((error, message)) => invocation.return_dbus_error(error.name(), &message),
            });
            broker.handle(&Request::new(connection, &text(1), &text(2), hints, flags, reply));
        }
        "CancelGetSecrets" => {
            broker.cancel(&text(0), &text(1));
            invocation.return_value(None);
        }
        "SaveSecrets" => {
            broker.save_secrets(&child(0).map_or_default(|c| Connection::from_variant(&c)));
            invocation.return_value(None);
        }
        "DeleteSecrets" => {
            broker.delete_secrets(&child(0).map_or_default(|c| Connection::from_variant(&c)));
            invocation.return_value(None);
        }
        _ => invocation.return_value(None),
    }
}

/// The broker a desktop's prompt drives, saving to the login keyring and recording flags through `nm`.
#[must_use]
pub fn broker(desktop: &Rc<Desktop>, nm: &Rc<Nm>, report: Rc<dyn Fn(&str)>) -> Rc<Broker> {
    let (asking, withdrawing, nm) = (Rc::clone(desktop), Rc::clone(desktop), Rc::clone(nm));
    let flags_report = Rc::clone(&report);
    Broker::new(
        Rc::new(move |question, on_answer| asking.ask(question, on_answer)),
        Rc::new(move |id| withdrawing.withdraw(id)),
        Rc::new(Keyring::default()),
        Rc::new(move |request, keys, saved| save_flags(&nm, request, keys, &flags_report, saved)),
        report,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "0b6a7a6e-1111-4c2b-9f00-000000000001";

    fn wifi(key_mgmt: &str) -> Connection {
        Connection { id: "HomeNet".into(), uuid: UUID.into(), key_mgmt: Some(key_mgmt.into()), ..Connection::default() }
    }

    fn vpn(data: &[(&str, &str)], secrets: &[(&str, &str)]) -> Connection {
        let pairs = |items: &[(&str, &str)]| items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        Connection {
            id: "Office".into(),
            uuid: UUID.into(),
            vpn_data: Some(pairs(data)),
            vpn_secrets: pairs(secrets),
            ..Connection::default()
        }
    }

    #[derive(Default)]
    struct FakeKeyring {
        saved: RefCell<HashMap<(String, String, String), String>>,
        refuse: bool,
    }

    impl SecretStore for FakeKeyring {
        fn get(&self, uuid: &str, setting: &str, key: &str) -> Option<String> {
            self.saved.borrow().get(&(uuid.into(), setting.into(), key.into())).cloned()
        }

        fn put(&self, uuid: &str, setting: &str, key: &str, value: &str, _label: &str) -> Result<(), String> {
            if self.refuse {
                return Err("The keyring is locked".into());
            }
            self.saved.borrow_mut().insert((uuid.into(), setting.into(), key.into()), value.into());
            Ok(())
        }

        fn clear(&self, uuid: &str, setting: Option<&str>, key: Option<&str>) {
            self.saved
                .borrow_mut()
                .retain(|(u, s, k), _| !(u == uuid && setting.is_none_or(|w| w == s) && key.is_none_or(|w| w == k)));
        }
    }

    type Reply = Result<String, (AgentError, String)>;

    type Prompted = Rc<RefCell<Vec<(QuestionView, Option<OnAnswer>)>>>;

    #[derive(Default)]
    struct Harness {
        keyring: Rc<FakeKeyring>,
        asked: Prompted,
        withdrawn: Rc<RefCell<Vec<QuestionId>>>,
        flags_saved: Rc<RefCell<Vec<bool>>>,
        reported: Rc<RefCell<Vec<String>>>,
        replies: Rc<RefCell<Vec<Reply>>>,
    }

    impl Harness {
        fn broker(&self) -> Rc<Broker> {
            let (asked, withdrawn, flags, reported) = (
                Rc::clone(&self.asked),
                Rc::clone(&self.withdrawn),
                Rc::clone(&self.flags_saved),
                Rc::clone(&self.reported),
            );
            Broker::new(
                Rc::new(move |question, on_answer| {
                    asked.borrow_mut().push((question, Some(on_answer)));
                    u64::try_from(asked.borrow().len()).unwrap()
                }),
                Rc::new(move |id| withdrawn.borrow_mut().push(id)),
                Rc::clone(&self.keyring) as Rc<dyn SecretStore>,
                Rc::new(move |_, _, saved| flags.borrow_mut().push(saved)),
                Rc::new(move |message| reported.borrow_mut().push(message.to_owned())),
            )
        }

        fn request(&self, connection: Connection, setting: &str, flags: u32, hints: &[&str]) -> Rc<Request> {
            let replies = Rc::clone(&self.replies);
            let hints = hints.iter().map(|h| (*h).to_owned()).collect();
            Request::new(
                connection,
                "/org/freedesktop/NetworkManager/Settings/1",
                setting,
                hints,
                flags,
                Box::new(move |answer| {
                    replies.borrow_mut().push(answer.map(|secrets| secrets.print(true).to_string()));
                }),
            )
        }

        fn answer(&self, index: usize, answer: Option<Answer>) {
            let on_answer = self.asked.borrow_mut()[index].1.take().unwrap();
            on_answer(answer);
        }
    }

    #[allow(clippy::unnecessary_wraps)] // the answer as the prompt hands it over
    fn answer(values: &[(&str, &str)], remember: bool) -> Option<Answer> {
        Some(Answer { values: values.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), remember })
    }

    #[allow(clippy::unnecessary_wraps)] // a reply, as the agent sends it
    fn error(code: AgentError, message: &str) -> Reply {
        Err((code, message.to_owned()))
    }

    #[allow(clippy::unnecessary_wraps)] // a reply, as the agent sends it
    fn psk(value: &str) -> Reply {
        Ok(format!("{{'802-11-wireless-security': {{'psk': <'{value}'>}}}}"))
    }

    #[test]
    fn a_saved_password_is_used_without_asking() {
        let h = Harness::default();
        h.keyring.put(UUID, WIFI_SECURITY, "psk", "hunter22", "").unwrap();
        h.broker().handle(&h.request(wifi("wpa-psk"), WIFI_SECURITY, 0, &[]));
        assert_eq!(*h.replies.borrow(), [psk("hunter22")]);
        assert!(h.asked.borrow().is_empty());
    }

    #[test]
    fn without_permission_to_ask_an_unsaved_password_is_refused() {
        let h = Harness::default();
        h.broker().handle(&h.request(wifi("wpa-psk"), WIFI_SECURITY, 0, &[]));
        assert_eq!(*h.replies.borrow(), [error(AgentError::NoSecrets, "not saved")]);
        assert!(h.asked.borrow().is_empty());
    }

    #[test]
    fn asks_and_saves_when_the_user_chooses_to() {
        let h = Harness::default();
        let broker = h.broker();
        broker.handle(&h.request(wifi("sae"), WIFI_SECURITY, ALLOW_INTERACTION, &[]));
        assert!(h.replies.borrow().is_empty(), "waits for the user; does not block or answer early");
        let question = h.asked.borrow()[0].0.clone();
        assert_eq!(question.title, "HomeNet");
        assert_eq!(question.message, "Wi-Fi: enter the password to connect");
        assert_eq!(
            question.fields,
            [FieldView { key: "psk".into(), label: "Password".into(), secret: true, value: String::new() }]
        );
        assert_eq!(
            (question.confirm_label.as_str(), question.remember_label.as_deref()),
            ("Connect", Some("Save password"))
        );
        assert_eq!(broker.pending(), 1);
        h.answer(0, answer(&[("psk", "correct horse")], true));
        assert_eq!(*h.replies.borrow(), [psk("correct horse")]);
        assert_eq!(h.keyring.get(UUID, WIFI_SECURITY, "psk").as_deref(), Some("correct horse"));
        assert_eq!(*h.flags_saved.borrow(), [true]);
        assert_eq!(broker.pending(), 0);
    }

    #[test]
    fn ask_every_time_clears_an_old_saved_password() {
        let h = Harness::default();
        h.keyring.put(UUID, WIFI_SECURITY, "psk", "old", "").unwrap();
        h.broker().handle(&h.request(wifi("wpa-psk"), WIFI_SECURITY, ALLOW_INTERACTION | REQUEST_NEW, &[]));
        assert!(h.asked.borrow()[0].0.message.starts_with("The password was not accepted. "));
        h.answer(0, answer(&[("psk", "new password")], false));
        assert!(h.keyring.saved.borrow().is_empty());
        assert_eq!(*h.flags_saved.borrow(), [false]);
    }

    #[test]
    fn dismissing_cancels_and_answers_once() {
        let h = Harness::default();
        let request = h.request(wifi("wpa-psk"), WIFI_SECURITY, ALLOW_INTERACTION, &[]);
        h.broker().handle(&request);
        h.answer(0, None);
        request.reply(Ok(secrets_variant(WIFI_SECURITY, &[])));
        assert_eq!(*h.replies.borrow(), [error(AgentError::UserCanceled, "dismissed")]);
    }

    #[test]
    fn networkmanager_cancelling_withdraws_the_prompt() {
        let h = Harness::default();
        let broker = h.broker();
        broker.handle(&h.request(wifi("wpa-psk"), WIFI_SECURITY, ALLOW_INTERACTION, &[]));
        broker.cancel("/org/freedesktop/NetworkManager/Settings/1", "some-other-setting");
        assert!(h.withdrawn.borrow().is_empty());
        broker.cancel("/org/freedesktop/NetworkManager/Settings/1", WIFI_SECURITY);
        assert_eq!(*h.withdrawn.borrow(), [1]);
        assert_eq!(*h.replies.borrow(), [error(AgentError::AgentCanceled, "cancelled by NetworkManager")]);
        assert_eq!(broker.pending(), 0);
    }

    #[test]
    fn secrets_this_agent_cannot_ask_for_are_declined() {
        for key_mgmt in ["wpa-eap", "none"] {
            let h = Harness::default();
            h.broker().handle(&h.request(wifi(key_mgmt), WIFI_SECURITY, ALLOW_INTERACTION, &[]));
            assert_eq!(*h.replies.borrow(), [error(AgentError::NoSecrets, "nothing this agent can ask")]);
            assert!(h.asked.borrow().is_empty());
        }
    }

    #[test]
    fn dot1x_enterprise_secrets_are_prompted_stored_and_flagged() {
        let h = Harness::default();
        h.broker().handle(&h.request(wifi("wpa-eap"), DOT1X, ALLOW_INTERACTION, &[]));
        assert_eq!(h.asked.borrow().len(), 1);
        assert_eq!(h.asked.borrow()[0].0.fields[0].key, "password");
        h.answer(0, answer(&[("password", "corp-s3cr3t")], true));
        assert_eq!(
            h.keyring.saved.borrow().get(&(UUID.into(), DOT1X.into(), "password".into())),
            Some(&"corp-s3cr3t".into())
        );
        assert_eq!(*h.flags_saved.borrow(), [true]);
        let updated = flagged(&nm::Settings::new(), DOT1X, &["password".to_owned()], true);
        assert_eq!(updated[DOT1X]["password-flags"], OwnedVariant::from(AGENT_OWNED));
    }

    #[test]
    fn vpn_hints_messages_and_flags() {
        let hints = |h: &[&str]| h.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let asked = needed(&vpn(&[], &[]), VPN, &hints(&["password", "x-vpn-message:Enter your office password"]));
        assert_eq!(asked, (vec!["password".to_owned()], "Enter your office password".to_owned()));
        assert_eq!(needed(&vpn(&[("connection-type", "password-tls")], &[]), VPN, &[]).0, ["password"]);
        assert_eq!(needed(&vpn(&[("connection-type", "tls")], &[]), VPN, &[]).0, Vec::<String>::new());
        let not_required = vpn(&[("password-flags", "4")], &[]);
        assert_eq!(needed(&not_required, VPN, &hints(&["password", "cert-pass"])).0, ["cert-pass"]);
        let malformed = vpn(&[("password-flags", "often")], &[]);
        assert_eq!(needed(&malformed, VPN, &hints(&["password"])).0, ["password"], "not a number: no flags");
        assert_eq!(needed(&vpn(&[("password-flags", " 4 ")], &[]), VPN, &hints(&["password"])).0, Vec::<String>::new());
        let answer = secrets_variant(VPN, &[("password".into(), "p".into())]);
        assert_eq!(answer.print(true).as_str(), "{'vpn': {'secrets': <{'password': 'p'}>}}");
    }

    #[test]
    fn agent_owned_vpn_secrets_another_tool_saves_are_kept_and_deleted_ones_forgotten() {
        let h = Harness::default();
        let broker = h.broker();
        let connection =
            vpn(&[("password-flags", "1"), ("otp-flags", "2")], &[("password", "s3cret"), ("otp", "123456")]);
        broker.save_secrets(&connection);
        let saved: Vec<String> = h.keyring.saved.borrow().values().cloned().collect();
        assert_eq!(saved, ["s3cret"], "never a not-saved one");
        broker.delete_secrets(&connection);
        assert!(h.keyring.saved.borrow().is_empty());
        broker.save_secrets(&wifi("wpa-psk"));
        assert!(h.keyring.saved.borrow().is_empty(), "Wi-Fi secrets are not kept here");
    }

    #[test]
    fn a_keyring_that_refuses_is_reported_and_networkmanager_still_answered() {
        let h =
            Harness { keyring: Rc::new(FakeKeyring { refuse: true, ..FakeKeyring::default() }), ..Harness::default() };
        h.broker().handle(&h.request(wifi("wpa-psk"), WIFI_SECURITY, ALLOW_INTERACTION, &[]));
        h.answer(0, answer(&[("psk", "correct horse")], true));
        assert_eq!(*h.reported.borrow(), ["The password for HomeNet could not be saved: The keyring is locked"]);
        assert_eq!(*h.replies.borrow(), [psk("correct horse")]);
    }

    #[test]
    fn the_connection_records_how_its_secrets_are_kept() {
        let mut settings = nm::Settings::new();
        settings.insert(WIFI_SECURITY.into(), neodesk_services::dbus::Props::new());
        let wifi_saved = flagged(&settings, WIFI_SECURITY, &["psk".into()], true);
        assert_eq!(wifi_saved[WIFI_SECURITY].get("psk-flags"), Some(&OwnedVariant::from(AGENT_OWNED)));
        let vpn_asked = flagged(&nm::Settings::new(), VPN, &["password".into(), "otp".into()], false);
        let data = <HashMap<String, String>>::try_from(vpn_asked[VPN]["data"].try_clone().unwrap()).unwrap();
        let expected: HashMap<String, String> =
            [("password-flags".into(), "2".into()), ("otp-flags".into(), "2".into())].into_iter().collect();
        assert_eq!(data, expected);
    }

    #[test]
    fn a_connection_reads_from_networkmanagers_dictionary() {
        let text = format!(
            "{{'connection': {{'id': <'Office'>, 'uuid': <'{UUID}'>}}, 'vpn': {{'data': <{{'connection-type': \
             'password'}}>, 'secrets': <{{'password': 'p'}}>}}, '802-11-wireless-security': {{'key-mgmt': <'sae'>}}}}"
        );
        let parsed = glib::Variant::parse(Some(glib::VariantTy::new("a{sa{sv}}").unwrap()), &text).unwrap();
        let connection = Connection::from_variant(&parsed);
        assert_eq!((connection.id.as_str(), connection.uuid.as_str()), ("Office", UUID));
        assert_eq!(connection.vpn_data, Some(vec![("connection-type".to_owned(), "password".to_owned())]));
        assert_eq!(connection.vpn_secrets, [("password".to_owned(), "p".to_owned())]);
        assert_eq!(connection.key_mgmt.as_deref(), Some("sae"));
    }
}
