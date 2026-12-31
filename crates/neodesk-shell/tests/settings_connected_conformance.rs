// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings' connected pages reproduce the Python reference case by case
//! (`tests/conformance/settings_connected_cases.json`, made by `tests/conformance/make_settings_connected_cases.py`):
//! what pw-dump output reads as and the commands each sound change runs, the priority rules, typed addresses, names
//! and passwords, each connection edit's checks and what it saves, saved connections' details, networks in range,
//! how a network is joined, Bluetooth devices, names and codes, the password agent's answers, and the pages' rows.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use neodesk_services::nm;
use neodesk_shell::settings::connected::backends::bluetooth::{self as bt, BluetoothService};
use neodesk_shell::settings::connected::backends::network::{
    self as net, Details, Edit, IpConfig, Join, ManualIp, NetworkService, Profile, WifiNetwork,
};
use neodesk_shell::settings::connected::backends::password_agent::{self as pa, AgentError};
use neodesk_shell::settings::connected::backends::sound::{self as snd, Device, Snapshot, Sound};
use neodesk_shell::settings::connected::pages::bluetooth::BluetoothPage;
use neodesk_shell::settings::connected::pages::network::{self as network_page, NetworkPage};
use neodesk_shell::settings::connected::pages::sound::app_labels;
use neodesk_shell::settings::controls::{Control, Res, Row};
use neodesk_shell::settings::tools::Runner;
use neodesk_shell::settings::view::QuestionView;
use serde_json::{Value, json};
use zbus::{Array, Dict, ObjectPath, OwnedVariant, Signature, Structure, Variant as ZVariant};

fn cases() -> Value {
    let file = Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../tests/conformance/settings_connected_cases.json");
    serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn texts(value: &Value) -> Vec<String> {
    list(value).iter().map(|v| text(v).to_owned()).collect()
}

fn outcome<T>(result: Res<T>, shown: impl FnOnce(T) -> Value) -> Value {
    match result {
        Ok(value) => json!({"ok": shown(value)}),
        Err(err) => json!({"error": err.0}),
    }
}

fn failed(message: &str) -> Value {
    json!({"error": message})
}

// GVariant text → D-Bus values ---------------------------------------------------------------------------------------

fn signature(text: &str) -> Signature {
    text.parse().unwrap()
}

fn to_value(variant: &glib::Variant) -> ZVariant<'static> {
    let kind = variant.type_().as_str().to_owned();
    match kind.as_str() {
        "b" => ZVariant::Bool(variant.get::<bool>().unwrap()),
        "y" => ZVariant::U8(variant.get::<u8>().unwrap()),
        "n" => ZVariant::I16(variant.get::<i16>().unwrap()),
        "q" => ZVariant::U16(variant.get::<u16>().unwrap()),
        "i" => ZVariant::I32(variant.get::<i32>().unwrap()),
        "u" => ZVariant::U32(variant.get::<u32>().unwrap()),
        "x" => ZVariant::I64(variant.get::<i64>().unwrap()),
        "t" => ZVariant::U64(variant.get::<u64>().unwrap()),
        "d" => ZVariant::F64(variant.get::<f64>().unwrap()),
        "s" => ZVariant::from(variant.str().unwrap().to_owned()),
        "o" => ZVariant::ObjectPath(ObjectPath::try_from(variant.str().unwrap().to_owned()).unwrap()),
        "v" => ZVariant::Variant(Box::new(to_value(&variant.as_variant().unwrap()))),
        _ if kind.starts_with("a{") => {
            let (key, value) = (&kind[2..3], &kind[3..kind.len() - 1]);
            let mut dict = Dict::new(&signature(key), &signature(value));
            for entry in variant.iter() {
                dict.append(to_value(&entry.child_value(0)), to_value(&entry.child_value(1))).unwrap();
            }
            ZVariant::Dict(dict)
        }
        _ if kind.starts_with('a') => {
            let mut array = Array::new(&signature(&kind[1..]));
            for item in variant.iter() {
                array.append(to_value(&item)).unwrap();
            }
            ZVariant::Array(array)
        }
        _ if kind.starts_with('(') => {
            let mut builder = Structure::builder();
            for field in variant.iter() {
                builder = builder.append_field(to_value(&field));
            }
            ZVariant::Structure(builder.build().unwrap())
        }
        other => panic!("no conversion for {other}"),
    }
}

fn parsed(kind: &str, text: &str) -> glib::Variant {
    glib::Variant::parse(Some(glib::VariantTy::new(kind).unwrap()), text).unwrap()
}

/// A profile's settings as NetworkManager's `GetSettings` hands them to the cache.
fn settings(text: &str) -> nm::Settings {
    let mut found = nm::Settings::new();
    for setting in parsed("a{sa{sv}}", text).iter() {
        let name = setting.child_value(0).str().unwrap().to_owned();
        let mut props = HashMap::new();
        for entry in setting.child_value(1).iter() {
            let key = entry.child_value(0).str().unwrap().to_owned();
            props.insert(key, OwnedVariant::try_from(to_value(&entry.child_value(1).as_variant().unwrap())).unwrap());
        }
        found.insert(name, props);
    }
    found
}

fn to_json(value: &ZVariant<'_>) -> Value {
    match value {
        ZVariant::Bool(b) => json!(b),
        ZVariant::U8(n) => json!(n),
        ZVariant::I32(n) => json!(n),
        ZVariant::U32(n) => json!(n),
        ZVariant::I64(n) => json!(n),
        ZVariant::Str(s) => json!(s.as_str()),
        ZVariant::Variant(inner) => to_json(inner),
        ZVariant::Array(array) => Value::Array(array.inner().iter().map(to_json).collect()),
        ZVariant::Dict(dict) => {
            Value::Object(dict.iter().map(|(k, v)| (to_json(k).as_str().unwrap().to_owned(), to_json(v))).collect())
        }
        other => panic!("no JSON for {other:?}"),
    }
}

fn settings_json(found: &nm::Settings) -> Value {
    Value::Object(
        found
            .iter()
            .map(|(name, props)| {
                (name.clone(), Value::Object(props.iter().map(|(k, v)| (k.clone(), to_json(v))).collect()))
            })
            .collect(),
    )
}

// Sound -----------------------------------------------------------------------------------------------------------

fn snapshot_json(found: &Snapshot) -> Value {
    json!({
        "devices": found.devices.iter().map(|d| json!({
            "id": d.id, "name": d.name, "description": d.description, "kind": d.kind, "channels": d.channels,
            "muted": d.muted, "default": d.default, "card": d.card, "volume": d.volume(), "balance": d.balance(),
        })).collect::<Vec<_>>(),
        "streams": found.streams.iter().map(|s| json!({"id": s.id, "app": s.app, "volume": s.volume, "muted": s.muted}))
            .collect::<Vec<_>>(),
        "cards": found.cards.iter().map(|k| json!({
            "id": k.id, "description": k.description, "bluetooth": k.bluetooth,
            "profiles": k.profiles.iter().map(|p| json!({
                "index": p.index, "name": p.name, "description": p.description, "available": p.available,
            })).collect::<Vec<_>>(),
            "active": k.active,
        })).collect::<Vec<_>>(),
    })
}

#[test]
fn pipewire_state_reads_as_the_reference_read_it() {
    for case in list(&cases()["sound_parse"]) {
        let found = outcome(snd::parse(text(&case["dump"])), |s| snapshot_json(&s));
        assert_eq!(found, case["result"], "{}", case["dump"]);
    }
}

fn recorder(calls: &Rc<RefCell<Vec<Vec<String>>>>) -> Runner {
    let dump = fs::read_to_string(
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/fixtures/pipewire/dump.json"),
    )
    .unwrap();
    let calls = Rc::clone(calls);
    Rc::new(move |args: &[&str]| {
        if args == ["pw-dump"] {
            return Ok(dump.clone());
        }
        calls.borrow_mut().push(args.iter().map(|a| (*a).to_owned()).collect());
        Ok(String::new())
    })
}

fn recorded(case: &Value, action: impl FnOnce(&Sound) -> Res<()>) {
    let home = tempfile::tempdir().unwrap();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let sound = Sound::new(home.path(), recorder(&calls));
    let result = outcome(action(&sound), |()| Value::Null);
    assert_eq!(result, case["result"], "{case}");
    assert_eq!(json!(*calls.borrow()), case["calls"], "{case}");
}

#[test]
fn each_sound_change_runs_what_the_reference_ran() {
    let all = cases();
    let commands = &all["commands"];
    for case in list(&commands["volume"]) {
        recorded(case, |s| s.set_volume(case["node"].as_i64().unwrap(), case["volume"].as_f64().unwrap()));
    }
    for case in list(&commands["mute"]) {
        recorded(case, |s| s.set_mute(case["node"].as_i64().unwrap(), case["muted"].as_bool().unwrap()));
    }
    for case in list(&commands["default"]) {
        recorded(case, |s| s.set_default(case["node"].as_i64().unwrap()));
    }
    for case in list(&commands["balance"]) {
        let spec = &case["device"];
        let name = text(&spec["name"]);
        let device = Device {
            id: 1,
            name: name.to_owned(),
            description: format!("{name} device"),
            kind: text(&spec["kind"]).to_owned(),
            channels: list(&spec["channels"]).iter().map(|c| c.as_f64().unwrap()).collect(),
            muted: false,
            default: false,
            card: None,
        };
        recorded(case, |s| s.set_balance(&device, case["balance"].as_f64().unwrap()));
    }
    for case in list(&commands["profile"]) {
        recorded(case, |s| s.set_profile(case["card"].as_i64().unwrap(), case["index"].as_i64().unwrap()));
    }
}

#[test]
fn the_priority_rules_are_written_and_read_as_the_reference_did() {
    let all = cases();
    for case in list(&all["priority"]["texts"]) {
        let home = tempfile::tempdir().unwrap();
        let sound = Sound::new(home.path(), recorder(&Rc::new(RefCell::new(Vec::new()))));
        sound.set_priority(&texts(&case["names"])).unwrap();
        assert_eq!(fs::read_to_string(sound.priority_path()).unwrap(), text(&case["text"]), "{case}");
    }
    for case in list(&all["priority"]["orders"]) {
        let home = tempfile::tempdir().unwrap();
        let sound = Sound::new(home.path(), recorder(&Rc::new(RefCell::new(Vec::new()))));
        fs::create_dir_all(sound.priority_path().parent().unwrap()).unwrap();
        fs::write(sound.priority_path(), text(&case["text"])).unwrap();
        assert_eq!(sound.priority(), texts(&case["names"]), "{case}");
    }
    for case in list(&all["app_labels"]) {
        let streams: Vec<snd::Stream> = texts(&case["apps"])
            .into_iter()
            .enumerate()
            .map(|(id, app)| snd::Stream { id: i64::try_from(id).unwrap(), app, volume: 1.0, muted: false })
            .collect();
        assert_eq!(app_labels(&streams), texts(&case["labels"]), "{case}");
    }
}

// Network ---------------------------------------------------------------------------------------------------------

fn manual_json(manual: Option<&ManualIp>) -> Value {
    manual.map_or(Value::Null, |m| json!({"address": m.address, "gateway": m.gateway, "dns": m.dns}))
}

fn manual(value: &Value) -> Option<ManualIp> {
    value.as_object().map(|m| ManualIp {
        address: text(&m["address"]).to_owned(),
        gateway: text(&m["gateway"]).to_owned(),
        dns: text(&m["dns"]).to_owned(),
    })
}

fn family(value: &Value) -> u8 {
    u8::try_from(value.as_u64().unwrap()).unwrap()
}

#[test]
fn typed_addresses_names_and_passwords_read_as_the_reference_read_them() {
    let all = cases();
    let network = &all["network_texts"];
    for case in list(&network["parse_fixed"]) {
        let found = network_page::parse_fixed(text(&case["text"]));
        assert_eq!(manual_json(Some(&found)), case["manual"], "{case}");
    }
    for case in list(&network["format_fixed"]) {
        assert_eq!(network_page::format_fixed(manual(&case["manual"]).as_ref()), text(&case["text"]), "{case}");
    }
    for case in list(&network["parse_manual"]) {
        let found = outcome(net::parse_manual(manual(&case["manual"]).as_ref(), family(&case["family"])), |f| {
            json!({
                "interface": f.interface.python(),
                "address": f.interface.ip.without_zone().python(),
                "prefix": f.interface.prefix,
                "gateway": f.gateway.as_ref().map(net_python),
                "servers": f.servers.iter().map(net_python).collect::<Vec<_>>(),
            })
        });
        assert_eq!(found, case["result"], "{case}");
    }
    for case in list(&network["ssid"]) {
        assert_eq!(outcome(net::check_ssid(text(&case["ssid"])), |()| Value::Null), case["result"], "{case}");
    }
}

fn net_python(ip: &neodesk_shell::settings::connected::backends::ipaddr::Ip) -> String {
    ip.python()
}

fn point(value: &Value) -> nm::AccessPoint {
    nm::AccessPoint {
        path: text(&value["path"]).to_owned(),
        ssid: value["ssid"].as_array().map(|b| b.iter().map(|n| u8::try_from(n.as_u64().unwrap()).unwrap()).collect()),
        bssid: String::new(),
        frequency: 0,
        strength: value["strength"].as_i64().unwrap(),
        mode: 0,
        flags: value["flags"].as_i64().unwrap(),
        wpa_flags: value["wpa"].as_i64().unwrap(),
        rsn_flags: value["rsn"].as_i64().unwrap(),
    }
}

fn network_json(n: &WifiNetwork) -> Value {
    json!({"ssid": n.ssid, "strength": n.strength, "secured": n.secured, "active": n.active, "saved": n.saved})
}

#[test]
fn networks_in_range_are_listed_as_the_reference_listed_them() {
    let all = cases();
    for case in list(&all["networks"]) {
        let adapters: Vec<(Option<String>, Vec<nm::AccessPoint>)> = list(&case["adapters"])
            .iter()
            .map(|a| (a["active"].as_str().map(str::to_owned), list(&a["points"]).iter().map(point).collect()))
            .collect();
        let found: Vec<Value> =
            net::networks_from(&adapters, &texts(&case["saved"])).iter().map(network_json).collect();
        assert_eq!(Value::Array(found), case["networks"], "{case}");
    }
    for case in list(&all["states"]) {
        let state = u32::try_from(case["state"].as_u64().unwrap()).unwrap();
        assert_eq!(net::state_text(state), text(&case["text"]), "{case}");
    }
}

fn wifi_profile(ssid: &str, uuid: &str) -> nm::Profile {
    let text = format!(
        "{{'connection': {{'id': <'{ssid}'>, 'uuid': <'{uuid}'>, 'type': <'802-11-wireless'>}}, '802-11-wireless': \
         {{'ssid': <b'{ssid}'>}}}}"
    );
    nm::Profile { path: format!("/saved/{ssid}"), settings: settings(&text) }
}

const UUID: &str = "11111111-1111-4111-8111-111111111111";

/// The access points the maker's Wi-Fi adapter has (`strongest_points`).
fn adapter_points() -> Vec<nm::AccessPoint> {
    let point = |path: &str, ssid: Option<&[u8]>, strength| nm::AccessPoint {
        path: path.to_owned(),
        ssid: ssid.map(<[u8]>::to_vec).filter(|s| !s.is_empty()),
        strength,
        ..nm::AccessPoint::default()
    };
    vec![
        point("/ap/1", Some(b"Home"), 40),
        point("/ap/2", Some(b"Home"), 70),
        point("/ap/3", Some(b"Cafe"), 70),
        point("/ap/4", Some(b"cafe"), 70),
        point("/ap/5", None, 99),
        point("/ap/6", Some(b""), 98),
        point("/ap/7", Some(b"Caf\xe9"), 10),
        point("/ap/8", Some("Wi-Fi ✓".as_bytes()), 70),
        point("/ap/9", Some(b"Zed"), 70),
        point("/ap/10", Some(b"Ho\0me"), 30),
        point("/ap/11", Some(b"\0x"), 97),
    ]
}

#[test]
fn networks_are_joined_as_the_reference_joined_them() {
    for case in list(&cases()["connect"]) {
        let saved: Vec<nm::Profile> = texts(&case["saved"]).iter().map(|s| wifi_profile(s, UUID)).collect();
        let adapter = ("/wifi".to_owned(), adapter_points());
        let adapter = if case["no_adapter"].as_bool() == Some(true) { None } else { Some(&adapter) };
        let (ssid, password) = (text(&case["ssid"]), text(&case["password"]));
        let planned = net::plan_join(ssid, password, case["hidden"].as_bool().unwrap(), adapter, &saved);
        let calls = match &planned {
            Ok((_, Join::Activate { profile, point })) => {
                let name = profile.trim_start_matches("/saved/");
                vec![json!({"activate": name, "point": point})]
            }
            Ok((_, Join::Add { settings, point })) => vec![json!({"add": settings_json(settings), "point": point})],
            Ok((_, Join::Replace { .. })) => panic!("the maker has no network to replace"),
            Err(_) => Vec::new(),
        };
        let result = outcome(planned, |_| json!(format!("Connecting to {ssid}…")));
        assert_eq!(result, case["result"], "{case}");
        assert_eq!(Value::Array(calls), case["calls"], "{case}");
    }
}

fn details_json(found: &Details) -> Value {
    let ip = |config: &IpConfig| json!({"method": config.method, "manual": manual_json(config.manual.as_ref())});
    json!({
        "autoconnect": found.autoconnect, "metered": found.metered, "mac_policy": found.mac_policy,
        "proxy": found.proxy, "ip4": ip(&found.ip4), "ip6": ip(&found.ip6),
    })
}

#[test]
fn saved_connections_read_as_the_reference_read_them() {
    for case in list(&cases()["details"]) {
        assert_eq!(details_json(&net::details_of(&settings(text(&case["profile"])))), case["details"], "{case}");
    }
}

fn edit(kind: &str, args: &[Value]) -> Edit {
    match kind {
        "ip" => Edit::Ip(
            family(&args[0]),
            text(&args[1]).to_owned(),
            args[2].as_array().map(|m| ManualIp {
                address: text(&m[0]).to_owned(),
                gateway: text(&m[1]).to_owned(),
                dns: text(&m[2]).to_owned(),
            }),
        ),
        "autoconnect" => Edit::Autoconnect(args[0].as_bool().unwrap()),
        "metered" => Edit::Metered(text(&args[0]).to_owned()),
        "mac" => Edit::MacPolicy(text(&args[0]).to_owned()),
        _ => Edit::Proxy(text(&args[0]).to_owned()),
    }
}

#[test]
fn each_edit_is_checked_and_saved_as_the_reference_did() {
    for case in list(&cases()["edits"]) {
        let change = edit(text(&case["edit"]), list(&case["args"]));
        let found = match (change.check(), case["profile"].as_str()) {
            (Err(err), _) => failed(&err.0),
            (Ok(_), None) => failed("that connection no longer exists"),
            (Ok(checked), Some(profile)) => {
                outcome(net::edited(&settings(profile), &checked), |saved| details_json(&net::details_of(&saved)))
            }
        };
        assert_eq!(found, case["result"], "{case}");
    }
}

// Bluetooth -------------------------------------------------------------------------------------------------------

#[test]
fn bluetooth_devices_names_and_codes_read_as_the_reference_read_them() {
    let all = cases();
    let bluetooth = &all["bluetooth"];
    for case in list(&bluetooth["objects"]) {
        let objects = parsed("a{oa{sa{sv}}}", text(&case["objects"]));
        assert_eq!(json!(bt::adapter_from(&objects)), case["adapter"], "{case}");
        let devices: Vec<Value> = bt::devices_from(&objects)
            .iter()
            .map(|d| {
                json!({
                    "path": d.path, "name": d.name, "address": d.address, "paired": d.paired,
                    "connected": d.connected, "trusted": d.trusted, "icon": d.icon, "battery": d.battery,
                })
            })
            .collect();
        assert_eq!(Value::Array(devices), case["devices"], "{case}");
    }
    for case in list(&bluetooth["names"]) {
        let found = match bt::check_name(text(&case["name"])) {
            Ok(_) => failed("no Bluetooth adapter (is bluetooth.service running?)"),
            Err(err) => failed(&err.0),
        };
        assert_eq!(found, case["result"], "{case}");
    }
    for case in list(&bluetooth["passkeys"]) {
        let found = match bt::passkey(text(&case["text"])) {
            Ok(code) => json!({"ok": code}),
            Err(err) => failed(&err),
        };
        assert_eq!(found, case["result"], "{case}");
    }
}

// Password agent --------------------------------------------------------------------------------------------------

fn connection(text: &str) -> pa::Connection {
    pa::Connection::from_variant(&parsed("a{sa{sv}}", text))
}

struct Keyring(HashMap<String, String>);

impl pa::SecretStore for Keyring {
    fn get(&self, _uuid: &str, _setting: &str, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn put(&self, _uuid: &str, _setting: &str, _key: &str, _value: &str, _label: &str) -> Result<(), String> {
        Ok(())
    }

    fn clear(&self, _uuid: &str, _setting: Option<&str>, _key: Option<&str>) {}
}

/// libnm's nick of the error code is its D-Bus name's last part.
fn nick(error: AgentError) -> &'static str {
    error.name().rsplit('.').next().unwrap()
}

fn broker_outcome(case: &Value) -> (Value, Value) {
    let saved: HashMap<String, String> =
        case["saved"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), text(v).to_owned())).collect();
    let asked: Rc<RefCell<Vec<QuestionView>>> = Rc::new(RefCell::new(Vec::new()));
    let replies: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
    let recording = Rc::clone(&asked);
    let broker = pa::Broker::new(
        Rc::new(move |question, _on_answer| {
            recording.borrow_mut().push(question);
            1
        }),
        Rc::new(|_| {}),
        Rc::new(Keyring(saved)),
        Rc::new(|_, _, _| {}),
        Rc::new(|_| {}),
    );
    let answered = Rc::clone(&replies);
    let request = pa::Request::new(
        connection(text(&case["connection"])),
        "/c/1",
        text(&case["setting"]),
        texts(&case["hints"]),
        u32::try_from(case["flags"].as_u64().unwrap()).unwrap(),
        Box::new(move |answer| {
            answered.borrow_mut().push(match answer {
                Ok(secrets) => json!({"secrets": secrets.print(true).as_str()}),
                Err((error, message)) => json!({"error": nick(error), "message": message}),
            });
        }),
    );
    broker.handle(&request);
    let question = asked.borrow().first().map_or(Value::Null, |q| {
        json!({
            "title": q.title, "message": q.message,
            "fields": q.fields.iter().map(|f| json!([f.key, f.label, f.secret])).collect::<Vec<_>>(),
            "confirm": q.confirm_label, "remember": q.remember_label,
        })
    });
    (Value::Array(replies.borrow().clone()), question)
}

#[test]
fn the_password_agent_answers_as_the_reference_answered() {
    let all = cases();
    let password = &all["password"];
    for case in list(&password["needed"]) {
        let (keys, message) =
            pa::needed(&connection(text(&case["connection"])), text(&case["setting"]), &texts(&case["hints"]));
        assert_eq!(json!([keys, message]), case["needed"], "{case}");
    }
    for case in list(&password["secrets"]) {
        let values: Vec<(String, String)> =
            list(&case["values"]).iter().map(|p| (text(&p[0]).to_owned(), text(&p[1]).to_owned())).collect();
        let variant = pa::secrets_variant(text(&case["setting"]), &values);
        assert_eq!(variant.print(true).as_str(), text(&case["variant"]), "{case}");
    }
    for case in list(&password["brokers"]) {
        let (replies, question) = broker_outcome(case);
        assert_eq!(replies, case["replies"], "{case}");
        assert_eq!(question, case["question"], "{case}");
    }
}

// Pages -------------------------------------------------------------------------------------------------------------

struct Listed {
    networks: Vec<WifiNetwork>,
    vpns: Vec<Profile>,
    wired: Vec<(String, String)>,
    devices: Vec<bt::Device>,
}

impl NetworkService for Listed {
    fn wifi_enabled(&self) -> bool {
        true
    }
    fn set_wifi_enabled(&self, _enabled: bool) -> Res<()> {
        Ok(())
    }
    fn networks(&self) -> Vec<WifiNetwork> {
        self.networks.clone()
    }
    fn wired(&self) -> Vec<(String, String)> {
        self.wired.clone()
    }
    fn vpns(&self) -> Vec<Profile> {
        self.vpns.clone()
    }
    fn portal(&self) -> bool {
        false
    }
    fn profiles(&self) -> Vec<Profile> {
        Vec::new()
    }
    fn details(&self, _uuid: &str) -> Res<Details> {
        Ok(network_page::no_selection())
    }
    fn set_ip(&self, _uuid: &str, _family: u8, _method: &str, _manual: Option<ManualIp>) -> Res<()> {
        Ok(())
    }
    fn set_autoconnect(&self, _uuid: &str, _enabled: bool) -> Res<()> {
        Ok(())
    }
    fn set_metered(&self, _uuid: &str, _value: &str) -> Res<()> {
        Ok(())
    }
    fn set_mac_policy(&self, _uuid: &str, _policy: &str) -> Res<()> {
        Ok(())
    }
    fn set_proxy(&self, _uuid: &str, _pac_url: &str) -> Res<()> {
        Ok(())
    }
    fn import_vpn(&self, _path: &str) -> Res<String> {
        Ok(String::new())
    }
    fn connect_wifi(&self, _ssid: &str, _password: &str, _hidden: bool) -> Res<String> {
        Ok(String::new())
    }
    fn forget(&self, _ssid: &str) -> Res<String> {
        Ok(String::new())
    }
    fn toggle(&self, _uuid: &str) -> Res<String> {
        Ok(String::new())
    }
}

impl BluetoothService for Listed {
    fn powered(&self) -> Res<bool> {
        Ok(true)
    }
    fn set_powered(&self, _on: bool) -> Res<()> {
        Ok(())
    }
    fn discoverable(&self) -> Res<bool> {
        Ok(false)
    }
    fn set_discoverable(&self, _on: bool) -> Res<()> {
        Ok(())
    }
    fn name(&self) -> Res<String> {
        Ok(String::new())
    }
    fn set_name(&self, _alias: &str) -> Res<()> {
        Ok(())
    }
    fn scanning(&self) -> Res<bool> {
        Ok(false)
    }
    fn scan(&self, _on: bool) -> Res<()> {
        Ok(())
    }
    fn devices(&self) -> Vec<bt::Device> {
        self.devices.clone()
    }
    fn pair(&self, _path: &str) -> Res<String> {
        Ok(String::new())
    }
    fn connect(&self, _path: &str) -> Res<String> {
        Ok(String::new())
    }
    fn disconnect(&self, _path: &str) -> Res<String> {
        Ok(String::new())
    }
    fn forget(&self, _path: &str) -> Res<String> {
        Ok(String::new())
    }
    fn set_trusted(&self, _path: &str, _on: bool) -> Res<()> {
        Ok(())
    }
}

fn rows_json(rows: &[Row]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| {
                json!({
                    "title": r.title, "detail": r.detail, "icon": r.icon,
                    "actions": r.actions.iter().map(|a| json!([a.label, a.text_hint, a.secret, a.destructive]))
                        .collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn listed(case: &Value) -> Rc<Listed> {
    Rc::new(Listed {
        networks: list(&case["wifi"])
            .iter()
            .map(|n| WifiNetwork {
                ssid: text(&n["ssid"]).to_owned(),
                strength: n["strength"].as_i64().unwrap(),
                secured: n["secured"].as_bool().unwrap(),
                active: n["active"].as_bool().unwrap(),
                saved: n["saved"].as_bool().unwrap(),
            })
            .collect(),
        vpns: list(&case["vpns"])
            .iter()
            .map(|v| Profile {
                uuid: text(&v["uuid"]).to_owned(),
                name: text(&v["name"]).to_owned(),
                kind: text(&v["kind"]).to_owned(),
                vpn_kind: String::new(),
                active: v["active"].as_bool().unwrap(),
            })
            .collect(),
        wired: list(&case["wired"]).iter().map(|w| (text(&w[0]).to_owned(), text(&w[1]).to_owned())).collect(),
        devices: list(&case["devices"])
            .iter()
            .map(|d| bt::Device {
                path: text(&d["path"]).to_owned(),
                name: text(&d["name"]).to_owned(),
                address: text(&d["address"]).to_owned(),
                paired: d["paired"].as_bool().unwrap(),
                connected: d["connected"].as_bool().unwrap(),
                trusted: d["trusted"].as_bool().unwrap(),
                icon: text(&d["icon"]).to_owned(),
                battery: d["battery"].as_i64(),
            })
            .collect(),
    })
}

fn no_browser() -> network_page::Opener {
    Rc::new(|_| Ok(()))
}

#[test]
fn the_pages_rows_read_as_the_reference_read_them() {
    let all = cases();
    let case = &all["rows"];
    let services = listed(case);
    let page = NetworkPage::new(Some(Rc::clone(&services) as Rc<dyn NetworkService>), no_browser());
    assert_eq!(rows_json(&page.network_rows().unwrap()), case["network_rows"]);
    assert_eq!(rows_json(&page.vpn_rows().unwrap()), case["vpn_rows"]);
    assert_eq!(rows_json(&page.wired_rows().unwrap()), case["wired_rows"]);
    assert_eq!(rows_json(&page.hidden_rows()), case["hidden_rows"]);
    let spec = page.spec();
    let named = (spec.advanced)().into_iter().flat_map(|s| s.controls).find(|c| c.label() == "Hidden network name");
    let Some(Control::Text(field)) = named else { panic!("no hidden network name") };
    (field.set)("  Attic ".to_owned()).unwrap();
    assert_eq!(rows_json(&page.hidden_rows()), case["named_hidden_rows"]);
    let blue = BluetoothPage::new(Some(services as Rc<dyn BluetoothService>), None);
    assert_eq!(rows_json(&blue.device_rows().unwrap()), case["device_rows"]);
    assert_eq!(rows_json(&blue.trust_rows().unwrap()), case["trust_rows"]);
}
