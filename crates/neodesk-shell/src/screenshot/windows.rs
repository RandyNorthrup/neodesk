// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The windows on screen at the moment of the key, their frames and which one has the focus, and where the pointer
//! is: asked of Hyprland's request socket (as `hyprctl` asks), on a worker, as the screen is copied.

use neodesk_core::compositor::Backend;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use serde_json::Value;

use super::pixels::Area;

/// A window on screen: its frame in the layout's logical pixels (Hyprland's `at` and `size`, without its border).
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// Hyprland's address for it.
    pub address: String,
    /// Its title.
    pub title: String,
    /// Its app's class.
    pub class: String,
    /// Its frame.
    pub frame: Area,
}

/// What the compositor said at the key: the windows shown, top first, the focused one, and the pointer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// The windows on the outputs' shown workspaces, the one on top first.
    pub windows: Vec<Window>,
    /// The address of the window with the keyboard focus.
    pub focused: Option<String>,
    /// The pointer, in the layout's logical pixels.
    pub pointer: Option<(f64, f64)>,
    /// The output with the focus, when the pointer is not known (Sway: the test compositor).
    pub output: Option<String>,
}

impl Scene {
    /// The window on top at the logical point (x, y).
    #[must_use]
    pub fn window_at(&self, x: f64, y: f64) -> Option<&Window> {
        self.windows.iter().find(|w| w.frame.contains(x, y))
    }

    /// The focused window, when it is on screen.
    #[must_use]
    pub fn focused_window(&self) -> Option<&Window> {
        let focused = self.focused.as_deref()?;
        self.windows.iter().find(|w| w.address == focused)
    }
}

fn number(value: &Value, index: usize) -> Option<f64> {
    value.get(index).and_then(Value::as_f64)
}

/// The scene from Hyprland's answers to `j/clients`, `j/monitors`, `j/activewindow` and `j/cursorpos`.
///
/// Shown are the mapped, unhidden windows on each output's workspace and special workspace. Hyprland does not say
/// how windows are stacked; on top are the special workspace's windows (drawn over the others), then floating
/// windows (over tiled ones), each the most recently focused first.
#[must_use]
pub fn scene(clients: &str, monitors: &str, active: &str, cursor: &str) -> Scene {
    let parse = |text: &str| serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    let monitors = parse(monitors);
    let mut shown: Vec<i64> = Vec::new();
    let mut special: Vec<i64> = Vec::new();
    for monitor in monitors.as_array().into_iter().flatten() {
        let id = |key: &str| monitor.get(key).and_then(|w| w.get("id")).and_then(Value::as_i64);
        shown.extend(id("activeWorkspace"));
        special.extend(id("specialWorkspace").filter(|id| *id != 0));
    }
    let mut ranked: Vec<(u8, i64, Window)> = Vec::new();
    for client in parse(clients).as_array().into_iter().flatten() {
        let flag = |key: &str| client.get(key).and_then(Value::as_bool).unwrap_or(false);
        let workspace = client.get("workspace").and_then(|w| w.get("id")).and_then(Value::as_i64);
        let Some(workspace) = workspace else { continue };
        let on_special = special.contains(&workspace);
        if !flag("mapped") || flag("hidden") || !(shown.contains(&workspace) || on_special) {
            continue;
        }
        let (Some(at), Some(size)) = (client.get("at"), client.get("size")) else { continue };
        let (Some(x), Some(y), Some(width), Some(height)) =
            (number(at, 0), number(at, 1), number(size, 0), number(size, 1))
        else {
            continue;
        };
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        let text = |key: &str| client.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let layer = match (on_special, flag("floating") || flag("pinned")) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        };
        let recency = client.get("focusHistoryID").and_then(Value::as_i64).unwrap_or(i64::MAX);
        let window = Window {
            address: text("address"),
            title: text("title"),
            class: text("class"),
            frame: Area { x, y, width, height },
        };
        ranked.push((layer, recency, window));
    }
    ranked.sort_by_key(|(layer, recency, _)| (*layer, *recency));
    let active = parse(active);
    let cursor = parse(cursor);
    let pointer = match (cursor.get("x").and_then(Value::as_f64), cursor.get("y").and_then(Value::as_f64)) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    };
    Scene {
        windows: ranked.into_iter().map(|(_, _, w)| w).collect(),
        focused: active.get("address").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned),
        pointer,
        output: None,
    }
}

/// What the compositor says at the key: native `neodesk-comp`, else Hyprland's windows and pointer, else Sway's
/// focused output (the test compositor), else nothing. Blocking: call it off the main loop.
#[must_use]
pub fn ask() -> Scene {
    ask_neodesk().or_else(ask_hyprland).or_else(ask_sway).unwrap_or_default()
}

/// Ask a running `neodesk-comp` instance for visible windows on the active workspace and focused window/output.
#[must_use]
pub fn ask_neodesk() -> Option<Scene> {
    let comp = NeoDeskComp::from_env()?;
    let (_, active_ws) = comp.workspaces().ok()?;
    let wire_windows = comp.wire_windows().ok()?;
    let focused = comp.active_window().ok().flatten().map(|w| w.address);
    let output = comp.focused_monitor().ok().map(|m| m.name);
    let mut ranked: Vec<(u8, usize, Window)> = wire_windows
        .into_iter()
        .enumerate()
        .filter(|(_, w)| w.workspace == active_ws && w.width > 0 && w.height > 0)
        .map(|(order, w)| {
            let tier = u8::from(!w.floating);
            let frame =
                Area { x: f64::from(w.x), y: f64::from(w.y), width: f64::from(w.width), height: f64::from(w.height) };
            (tier, order, Window { address: w.address, title: w.title, class: w.wm_class, frame })
        })
        .collect();
    ranked.sort_by_key(|(tier, order, _)| (*tier, *order));
    Some(Scene { windows: ranked.into_iter().map(|(_, _, w)| w).collect(), focused, pointer: None, output })
}

fn ask_sway() -> Option<Scene> {
    let socket = std::env::var_os("SWAYSOCK").filter(|s| !s.is_empty())?;
    let outputs =
        neodesk_services::compositor::sway_request(std::path::Path::new(&socket), SWAY_GET_OUTPUTS, "").ok()?;
    let focused = neodesk_services::compositor::parse_sway_outputs(&outputs).into_iter().find(|m| m.focused)?;
    Some(Scene { output: Some(focused.name), ..Scene::default() })
}

/// Sway's request for its outputs.
const SWAY_GET_OUTPUTS: u32 = 3;

/// Ask the running Hyprland (None outside Hyprland). Blocking: call it off the main loop.
#[must_use]
pub fn ask_hyprland() -> Option<Scene> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let folder = neodesk_services::compositor::hyprland_dir(runtime.as_deref(), signature.as_deref())?;
    let hyprland = neodesk_services::compositor::Hyprland::new(folder, "");
    let ask = |request: &str| hyprland.request(request).unwrap_or_default();
    Some(scene(&ask("j/clients"), &ask("j/monitors"), &ask("j/activewindow"), &ask("j/cursorpos")))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn client(address: &str, workspace: i64, at: [i64; 2], size: [i64; 2], floating: bool, recency: i64) -> Value {
        json!({"address": address, "title": format!("{address} title"), "class": "app", "mapped": true,
               "hidden": false, "workspace": {"id": workspace, "name": workspace.to_string()}, "at": at,
               "size": size, "floating": floating, "pinned": false, "focusHistoryID": recency})
    }

    #[test]
    fn only_windows_on_shown_workspaces_count_and_the_top_one_is_found() {
        let clients = json!([
            client("0xtiled", 1, [0, 30], [640, 770], false, 0),
            client("0xfloat", 1, [100, 100], [300, 200], true, 2),
            client("0xother", 2, [0, 30], [640, 770], false, 1),
            client("0xscratch", -98, [200, 150], [100, 100], true, 3),
            json!({"address": "0xhidden", "mapped": true, "hidden": true, "workspace": {"id": 1}, "at": [0, 0], "size": [5, 5]}),
        ]);
        let monitors = json!([{"name": "eDP-1", "activeWorkspace": {"id": 1}, "specialWorkspace": {"id": -98}},
                              {"name": "HDMI-A-1", "activeWorkspace": {"id": 3}, "specialWorkspace": {"id": 0}}]);
        let found =
            scene(&clients.to_string(), &monitors.to_string(), r#"{"address": "0xtiled"}"#, r#"{"x": 120, "y": 140}"#);
        let order: Vec<&str> = found.windows.iter().map(|w| w.address.as_str()).collect();
        assert_eq!(order, ["0xscratch", "0xfloat", "0xtiled"]);
        assert_eq!(found.window_at(250.0, 160.0).map(|w| w.address.as_str()), Some("0xscratch"), "special on top");
        assert_eq!(found.window_at(120.0, 120.0).map(|w| w.address.as_str()), Some("0xfloat"), "floating over tiled");
        assert_eq!(found.window_at(10.0, 500.0).map(|w| w.address.as_str()), Some("0xtiled"));
        assert_eq!(found.window_at(10.0, 10.0), None, "the bar's strip");
        assert_eq!(
            found.focused_window().map(|w| w.frame),
            Some(Area { x: 0.0, y: 30.0, width: 640.0, height: 770.0 })
        );
        assert_eq!(found.pointer, Some((120.0, 140.0)));
    }

    #[test]
    fn nonsense_answers_give_an_empty_scene() {
        assert_eq!(scene("Hyprland is not answering", "", "{}", "x"), Scene::default());
        let unfocused = scene("[]", "[]", r#"{"address": ""}"#, "{}");
        assert_eq!(unfocused.focused, None);
    }
}
