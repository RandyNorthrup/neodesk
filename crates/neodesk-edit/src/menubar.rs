// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native `com.canonical.dbusmenu` publisher for `neodesk-edit` registering with `org.neodesk.Bar.MenuBar`.
//!
//! Keeps the editor chrome clean while giving NeoDesk's 30 px slide-out App Menu Bar Tray a full
//! working `File`, `Edit`, and `View` menu bar over the session bus.

use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

const MENU_PATH: &str = "/org/neodesk/TextEditor/Menu";
const APP_ID: &str = "org.neodesk.TextEditor";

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

/// Menu item IDs dispatched when the user clicks an entry in NeoDesk's slide-out menu bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    NewTab,
    Open,
    Save,
    SaveAs,
    CloseTab,
    FindReplace,
    ToggleWrap,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

impl MenuAction {
    #[must_use]
    pub const fn from_id(id: i32) -> Option<Self> {
        match id {
            101 => Some(Self::NewTab),
            102 => Some(Self::Open),
            103 => Some(Self::Save),
            104 => Some(Self::SaveAs),
            106 => Some(Self::CloseTab),
            201 => Some(Self::FindReplace),
            202 => Some(Self::ToggleWrap),
            301 => Some(Self::ZoomIn),
            302 => Some(Self::ZoomOut),
            303 => Some(Self::ZoomReset),
            _ => None,
        }
    }
}

fn node(id: i32, props: &[(&str, glib::Variant)], children: Vec<glib::Variant>) -> glib::Variant {
    let mut dict: HashMap<String, glib::Variant> = HashMap::new();
    for (k, v) in props {
        dict.insert((*k).to_owned(), v.clone());
    }
    let wrapped_children: Vec<glib::Variant> = children.into_iter().map(|c| glib::Variant::from_variant(&c)).collect();
    let arr = glib::Variant::array_from_iter::<glib::Variant>(wrapped_children);
    glib::Variant::tuple_from_iter([id.to_variant(), dict.to_variant(), arr])
}

fn item(id: i32, label: &str, shortcut: Option<&[&str]>) -> glib::Variant {
    let mut props: Vec<(&str, glib::Variant)> =
        vec![("label", label.to_variant()), ("enabled", true.to_variant()), ("visible", true.to_variant())];
    if let Some(keys) = shortcut {
        let chord: Vec<Vec<String>> = vec![keys.iter().map(|s| (*s).to_owned()).collect()];
        props.push(("shortcut", chord.to_variant()));
    }
    node(id, &props, Vec::new())
}

fn separator(id: i32) -> glib::Variant {
    node(id, &[("type", "separator".to_variant()), ("visible", true.to_variant())], Vec::new())
}

fn build_menu_layout() -> glib::Variant {
    let file_menu = node(
        10,
        &[
            ("label", "_File".to_variant()),
            ("children-display", "submenu".to_variant()),
            ("enabled", true.to_variant()),
            ("visible", true.to_variant()),
        ],
        vec![
            item(101, "New Tab", Some(&["Control", "t"])),
            item(102, "Open\u{2026}", Some(&["Control", "o"])),
            item(103, "Save", Some(&["Control", "s"])),
            item(104, "Save As\u{2026}", Some(&["Control", "Shift", "s"])),
            separator(105),
            item(106, "Close Tab", Some(&["Control", "w"])),
        ],
    );

    let edit_menu = node(
        20,
        &[
            ("label", "_Edit".to_variant()),
            ("children-display", "submenu".to_variant()),
            ("enabled", true.to_variant()),
            ("visible", true.to_variant()),
        ],
        vec![item(201, "Find & Replace", Some(&["Control", "f"])), item(202, "Toggle Word Wrap", None)],
    );

    let view_menu = node(
        30,
        &[
            ("label", "_View".to_variant()),
            ("children-display", "submenu".to_variant()),
            ("enabled", true.to_variant()),
            ("visible", true.to_variant()),
        ],
        vec![
            item(301, "Zoom In", Some(&["Control", "plus"])),
            item(302, "Zoom Out", Some(&["Control", "minus"])),
            item(303, "Reset Zoom", Some(&["Control", "0"])),
        ],
    );

    node(
        0,
        &[("children-display", "submenu".to_variant()), ("visible", true.to_variant())],
        vec![file_menu, edit_menu, view_menu],
    )
}

/// Active D-Bus menu registration kept alive for the lifetime of the editor window.
pub struct MenuRegistration {
    bus: gio::DBusConnection,
    reg_id: Option<gio::RegistrationId>,
    watcher_id: Option<gio::WatcherId>,
}

fn announce_to_bar(bus: &gio::DBusConnection) {
    // Register with neodesk-bar asynchronously so startup is never blocked if the bar isn't running.
    bus.call(
        Some("org.neodesk.Bar.MenuBar"),
        "/org/neodesk/Bar/MenuBar",
        "org.neodesk.Bar.MenuBar",
        "SetAppMenu",
        Some(&(APP_ID, "", MENU_PATH).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1_000,
        gio::Cancellable::NONE,
        |_| {},
    );
}

impl MenuRegistration {
    /// Export `/org/neodesk/TextEditor/Menu` on the session bus and register with `org.neodesk.Bar.MenuBar`.
    #[must_use]
    pub fn register(on_action: Rc<dyn Fn(MenuAction)>) -> Option<Self> {
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        let info = gio::DBusNodeInfo::for_xml(DBUSMENU_XML).ok()?;
        let iface = info.lookup_interface("com.canonical.dbusmenu")?;

        let reg_id = bus
            .register_object(MENU_PATH, &iface)
            .method_call(move |_conn, _sender, _path, _iface, method, params, invocation| match method {
                "GetLayout" => {
                    let layout = build_menu_layout();
                    let reply = glib::Variant::tuple_from_iter([1_u32.to_variant(), layout]);
                    invocation.return_value(Some(&reply));
                }
                "AboutToShow" => {
                    invocation.return_value(Some(&(false,).to_variant()));
                }
                "Event" => {
                    if let Some((id, event_id, _data, _ts)) = params.get::<(i32, String, glib::Variant, u32)>()
                        && event_id == "clicked"
                        && let Some(action) = MenuAction::from_id(id)
                    {
                        on_action(action);
                    }
                    invocation.return_value(None);
                }
                _ => invocation.return_value(None),
            })
            .build()
            .ok()?;

        // Watch org.neodesk.Bar.MenuBar so the editor registers immediately when the bar is running
        // and re-registers automatically if neodesk-bar restarts while editor windows remain open.
        let watcher_id = gio::bus_watch_name_on_connection(
            &bus,
            "org.neodesk.Bar.MenuBar",
            gio::BusNameWatcherFlags::NONE,
            |conn, _name, _owner| announce_to_bar(&conn),
            |_conn, _name| {},
        );

        Some(Self { bus, reg_id: Some(reg_id), watcher_id: Some(watcher_id) })
    }
}

impl Drop for MenuRegistration {
    fn drop(&mut self) {
        if let Some(watcher) = self.watcher_id.take() {
            gio::bus_unwatch_name(watcher);
        }
        let _ = self.bus.call_sync(
            Some("org.neodesk.Bar.MenuBar"),
            "/org/neodesk/Bar/MenuBar",
            "org.neodesk.Bar.MenuBar",
            "ClearAppMenu",
            Some(&(APP_ID,).to_variant()),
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

    #[test]
    fn menu_layout_matches_canonical_dbusmenu_signature() {
        let layout = build_menu_layout();
        assert_eq!(layout.type_().as_str(), "(ia{sv}av)");
        assert_eq!(MenuAction::from_id(101), Some(MenuAction::NewTab));
        assert_eq!(MenuAction::from_id(303), Some(MenuAction::ZoomReset));
        assert_eq!(MenuAction::from_id(999), None);
    }
}
