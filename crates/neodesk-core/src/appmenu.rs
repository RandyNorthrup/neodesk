// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Canonical reusable `com.canonical.dbusmenu` publisher for NeoDesk native applications.
//!
//! Exports a clean menu tree on the session bus and registers it with `org.neodesk.Bar.MenuBar`
//! so NeoDesk's manual slide-down App Menu Bar Tray displays native top-level menus (`File`,
//! `Edit`, `View`, etc.) for every focused NeoDesk application. Automatically re-registers via
//! `gio::bus_watch_name_on_connection` if `neodesk-bar` restarts while app windows stay open.

use std::collections::HashMap;
use std::rc::Rc;

use gio::prelude::*;

const BAR_MENUBAR_BUS: &str = "org.neodesk.Bar.MenuBar";
const BAR_MENUBAR_PATH: &str = "/org/neodesk/Bar/MenuBar";
const BAR_MENUBAR_IFACE: &str = "org.neodesk.Bar.MenuBar";

const DBUSMENU_XML: &str = r#"
<node>
  <interface name="com.canonical.dbusmenu">
    <method name="GetLayout">
      <arg type="i" name="parentId" direction="in"/>
      <arg type="i" name="recursionDepth" direction="in"/>
      <arg type="as" name="propertyNames" direction="in"/>
      <arg type="u" name="revision" direction="out"/>
      <arg type="(ia{sv}av)" name="layout" direction="out"/>
    </method>
    <method name="AboutToShow">
      <arg type="i" name="id" direction="in"/>
      <arg type="b" name="needUpdate" direction="out"/>
    </method>
    <method name="Event">
      <arg type="i" name="id" direction="in"/>
      <arg type="s" name="eventId" direction="in"/>
      <arg type="v" name="data" direction="in"/>
      <arg type="u" name="timestamp" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// One item inside a top-level App Menu section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEntry {
    /// Clickable menu entry with unique action ID, human label, and optional shortcut chord.
    Action {
        /// Unique positive item ID dispatched back to `on_action`.
        id: i32,
        /// Menu entry label (e.g. `"Open\u{2026}"`).
        label: &'static str,
        /// Optional keyboard accelerator chord (e.g. `Some(&["Control", "o"])`).
        shortcut: Option<&'static [&'static str]>,
    },
    /// Visual horizontal separator between groups of actions.
    Separator {
        /// Unique separator node ID.
        id: i32,
    },
}

/// One top-level menu header (`_File`, `_Edit`, `_View`, etc.) in the slide-down App Menu Bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuSection {
    /// Unique top-level submenu ID (e.g. `10`, `20`, `30`).
    pub id: i32,
    /// Top-level label (mnemonic `_` stripped automatically by `neodesk-bar`).
    pub label: &'static str,
    /// Ordered entries inside this submenu.
    pub items: &'static [MenuEntry],
}

fn dbus_node(id: i32, props: &[(&str, glib::Variant)], children: Vec<glib::Variant>) -> glib::Variant {
    let mut dict: HashMap<String, glib::Variant> = HashMap::new();
    for (k, v) in props {
        dict.insert((*k).to_owned(), v.clone());
    }
    let wrapped_children: Vec<glib::Variant> = children.into_iter().map(|c| glib::Variant::from_variant(&c)).collect();
    let arr = glib::Variant::array_from_iter::<glib::Variant>(wrapped_children);
    glib::Variant::tuple_from_iter([id.to_variant(), dict.to_variant(), arr])
}

/// Encode `sections` as a canonical `com.canonical.dbusmenu` `(ia{sv}av)` layout variant.
#[must_use]
pub fn build_layout(sections: &[MenuSection]) -> glib::Variant {
    let top_menus: Vec<glib::Variant> = sections
        .iter()
        .map(|sec| {
            let entries: Vec<glib::Variant> = sec
                .items
                .iter()
                .map(|entry| match *entry {
                    MenuEntry::Action { id, label, shortcut } => {
                        let mut props: Vec<(&str, glib::Variant)> = vec![
                            ("label", label.to_variant()),
                            ("enabled", true.to_variant()),
                            ("visible", true.to_variant()),
                        ];
                        if let Some(keys) = shortcut {
                            let chord: Vec<Vec<String>> = vec![keys.iter().map(|s| (*s).to_owned()).collect()];
                            props.push(("shortcut", chord.to_variant()));
                        }
                        dbus_node(id, &props, Vec::new())
                    }
                    MenuEntry::Separator { id } => {
                        dbus_node(id, &[("type", "separator".to_variant()), ("visible", true.to_variant())], Vec::new())
                    }
                })
                .collect();
            dbus_node(
                sec.id,
                &[
                    ("label", sec.label.to_variant()),
                    ("children-display", "submenu".to_variant()),
                    ("enabled", true.to_variant()),
                    ("visible", true.to_variant()),
                ],
                entries,
            )
        })
        .collect();

    dbus_node(0, &[("children-display", "submenu".to_variant()), ("visible", true.to_variant())], top_menus)
}

fn announce_to_bar(bus: &gio::DBusConnection, app_id: &str, object_path: &str) {
    // Asynchronous call so app startup is never blocked when neodesk-bar isn't running.
    bus.call(
        Some(BAR_MENUBAR_BUS),
        BAR_MENUBAR_PATH,
        BAR_MENUBAR_IFACE,
        "SetAppMenu",
        Some(&(app_id, "", object_path).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1_000,
        gio::Cancellable::NONE,
        |_| {},
    );
}

/// Active D-Bus menu registration kept alive for the lifetime of an application window.
pub struct AppMenuRegistration {
    bus: gio::DBusConnection,
    app_id: &'static str,
    reg_id: Option<gio::RegistrationId>,
    watcher_id: Option<gio::WatcherId>,
}

impl AppMenuRegistration {
    /// Export `sections` at `object_path` on the session bus and announce `app_id` to `org.neodesk.Bar.MenuBar`.
    #[must_use]
    pub fn register(
        app_id: &'static str,
        object_path: &'static str,
        sections: &'static [MenuSection],
        on_action: Rc<dyn Fn(i32)>,
    ) -> Option<Self> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let info = gio::DBusNodeInfo::for_xml(DBUSMENU_XML).ok()?;
        let iface = info.lookup_interface("com.canonical.dbusmenu")?;

        let reg_id = bus
            .register_object(object_path, &iface)
            .method_call(move |_conn, _sender, _path, _iface, method, params, invocation| match method {
                "GetLayout" => {
                    let layout = build_layout(sections);
                    let reply = glib::Variant::tuple_from_iter([1_u32.to_variant(), layout]);
                    invocation.return_value(Some(&reply));
                }
                "AboutToShow" => {
                    invocation.return_value(Some(&(false,).to_variant()));
                }
                "Event" => {
                    if let Some((id, event_id, _data, _ts)) = params.get::<(i32, String, glib::Variant, u32)>()
                        && event_id == "clicked"
                    {
                        on_action(id);
                    }
                    invocation.return_value(None);
                }
                _ => invocation.return_value(None),
            })
            .build()
            .ok()?;

        let watcher_id = gio::bus_watch_name_on_connection(
            &bus,
            BAR_MENUBAR_BUS,
            gio::BusNameWatcherFlags::NONE,
            move |conn, _name, _owner| announce_to_bar(&conn, app_id, object_path),
            |_conn, _name| {},
        );

        Some(Self { bus, app_id, reg_id: Some(reg_id), watcher_id: Some(watcher_id) })
    }
}

impl Drop for AppMenuRegistration {
    fn drop(&mut self) {
        if let Some(watcher) = self.watcher_id.take() {
            gio::bus_unwatch_name(watcher);
        }
        let _ = self.bus.call_sync(
            Some(BAR_MENUBAR_BUS),
            BAR_MENUBAR_PATH,
            BAR_MENUBAR_IFACE,
            "ClearAppMenu",
            Some(&(self.app_id,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            500,
            gio::Cancellable::NONE,
        );
        if let Some(id) = self.reg_id.take() {
            let _ = self.bus.unregister_object(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &[MenuSection] = &[MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "New", shortcut: Some(&["Control", "n"]) },
            MenuEntry::Separator { id: 102 },
            MenuEntry::Action { id: 103, label: "Close", shortcut: Some(&["Control", "w"]) },
        ],
    }];

    #[test]
    fn build_layout_matches_canonical_dbusmenu_signature() {
        let layout = build_layout(SAMPLE);
        assert_eq!(layout.type_().as_str(), "(ia{sv}av)");
        assert_eq!(layout.n_children(), 3);
    }

    #[test]
    fn app_menu_registration_serves_dbusmenu_methods_when_session_bus_is_available() {
        let ctx = glib::MainContext::default();
        let _owner = loop {
            if let Ok(guard) = ctx.acquire() {
                break guard;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return;
        };
        let clicked = Rc::new(std::cell::RefCell::new(Vec::<i32>::new()));
        let clicked_cb = Rc::clone(&clicked);
        let path = "/org/neodesk/TestAppMenuCoverage";
        let reg = AppMenuRegistration::register(
            "org.neodesk.TestCoverage",
            path,
            SAMPLE,
            Rc::new(move |id| clicked_cb.borrow_mut().push(id)),
        )
        .expect("register dbusmenu");

        let unique = bus.unique_name().expect("unique name").to_string();
        let done = Rc::new(std::cell::Cell::new(false));
        let done_c = Rc::clone(&done);
        let empty_props: Vec<String> = Vec::new();
        let bus_step2 = bus.clone();
        let unique_2 = unique.clone();
        bus.call(
            Some(&unique),
            path,
            "com.canonical.dbusmenu",
            "GetLayout",
            Some(&(0_i32, -1_i32, empty_props).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2_000,
            gio::Cancellable::NONE,
            move |res| {
                assert!(res.is_ok(), "GetLayout failed: {res:?}");
                let bus_step3 = bus_step2.clone();
                let unique_3 = unique_2.clone();
                let done_step3 = Rc::clone(&done_c);
                bus_step2.call(
                    Some(&unique_2),
                    path,
                    "com.canonical.dbusmenu",
                    "AboutToShow",
                    Some(&(10_i32,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    2_000,
                    gio::Cancellable::NONE,
                    move |res| {
                        assert!(res.is_ok(), "AboutToShow failed: {res:?}");
                        let ev_data = glib::Variant::from_variant(&"".to_variant());
                        let params = glib::Variant::tuple_from_iter([
                            101_i32.to_variant(),
                            "clicked".to_variant(),
                            ev_data,
                            0_u32.to_variant(),
                        ]);
                        bus_step3.call(
                            Some(&unique_3),
                            path,
                            "com.canonical.dbusmenu",
                            "Event",
                            Some(&params),
                            None,
                            gio::DBusCallFlags::NONE,
                            2_000,
                            gio::Cancellable::NONE,
                            move |res| {
                                assert!(res.is_ok(), "Event failed: {res:?}");
                                done_step3.set(true);
                            },
                        );
                    },
                );
            },
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline && !done.get() {
            ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        assert!(done.get(), "dbusmenu calls did not complete in time");
        assert_eq!(*clicked.borrow(), vec![101]);
        drop(reg);
        while ctx.iteration(false) {}
    }
}
