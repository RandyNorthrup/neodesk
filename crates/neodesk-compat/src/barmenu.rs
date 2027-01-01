// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Top Bar Slide-Out Menu (`org.neodesk.Bar.MenuBar` + `com.canonical.dbusmenu`) bridge
//! for running Windows applications and Console ROMs.
//!
//! Instead of spawning any extra floating window or overlapping UI, every natively launched
//! Windows app or Console ROM exports its options directly into NeoDesk's existing 30 px Top Bar
//! Slide-Out Menu Bar Tray (`Super+Alt+M` or clicking open bar space). When the app or game
//! closes, this lightweight companion exits cleanly, D-Bus prunes the menu automatically, and
//! NeoDesk Game Mode restores.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::process::Child;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;
use gtk::prelude::GtkApplicationExt as _;
use neodesk_compat_core::prefix::{AppManifest, GraphicsDriver, WindowsEngine, prefix_dir};
use neodesk_compat_core::rom::{
    self, AspectRatio, ControllerProfile, RomLaunchPlan, RomSettings, VideoFilter, VsyncMode,
};
use neodesk_core::launching;
use neodesk_core::paths::XdgDirs;

use crate::{
    pin_windows_app, repair_installed_app, save_windows_settings, set_compositor_game_mode, spawn_rom_child,
    spawn_windows_child,
};

const BAR_MENUBAR_BUS: &str = "org.neodesk.Bar.MenuBar";
const BAR_MENUBAR_PATH: &str = "/org/neodesk/Bar/MenuBar";
const DBUSMENU_PATH: &str = "/org/neodesk/Compat/Menu";
const DBUSMENU_IFACE: &str = "com.canonical.dbusmenu";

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
    <signal name="LayoutUpdated">
      <arg type="u" name="revision"/>
      <arg type="i" name="parent"/>
    </signal>
  </interface>
</node>
"#;

// ── ROM Menu Action IDs ───────────────────────────────────────────────────────
const ROM_SAVE_STATE: i32 = 101;
const ROM_LOAD_STATE: i32 = 102;
const ROM_PAUSE: i32 = 103;
const ROM_FAST_FORWARD: i32 = 104;
const ROM_SCREENSHOT: i32 = 105;
const ROM_FULLSCREEN: i32 = 106;
const ROM_RESET: i32 = 107;
const ROM_PIN: i32 = 108;
const ROM_QUIT: i32 = 109;

const ROM_ASPECT_AUTO: i32 = 201;
const ROM_ASPECT_43: i32 = 202;
const ROM_ASPECT_169: i32 = 203;
const ROM_ASPECT_INT: i32 = 204;

const ROM_SCALE_1X: i32 = 211;
const ROM_SCALE_2X: i32 = 212;
const ROM_SCALE_3X: i32 = 213;
const ROM_SCALE_4X: i32 = 214;

const ROM_FILTER_SHARP: i32 = 221;
const ROM_FILTER_SMOOTH: i32 = 222;
const ROM_FILTER_CRT: i32 = 223;
const ROM_FILTER_LCD: i32 = 224;

const ROM_VSYNC_ADAPTIVE: i32 = 231;
const ROM_VSYNC_LOCKED: i32 = 232;
const ROM_VSYNC_LOWLAT: i32 = 233;
const ROM_APPLY_RELAUNCH: i32 = 240;

const ROM_CTRL_AUTO: i32 = 301;
const ROM_CTRL_KB: i32 = 302;
const ROM_CTRL_DPAD: i32 = 303;
const ROM_REWIND: i32 = 310;
const ROM_MUTE: i32 = 311;
const ROM_GAME_MODE: i32 = 312;
const ROM_FPS: i32 = 313;

const ROM_OPEN_SAVES: i32 = 401;
const ROM_OPEN_FIRMWARE: i32 = 402;

// ── Windows App Menu Action IDs ───────────────────────────────────────────────
const WIN_OPEN_FOLDER: i32 = 501;
const WIN_PIN: i32 = 502;
const WIN_REPAIR: i32 = 503;
const WIN_APPLY_RELAUNCH: i32 = 504;
const WIN_QUIT: i32 = 505;

const WIN_DRV_WAYLAND: i32 = 601;
const WIN_DRV_X11: i32 = 602;
const WIN_DPI_AUTO: i32 = 610;
const WIN_DPI_100: i32 = 611;
const WIN_DPI_125: i32 = 612;
const WIN_DPI_150: i32 = 613;
const WIN_DPI_200: i32 = 614;

const WIN_ENGINE_DESKTOP: i32 = 701;
const WIN_ENGINE_GAMING: i32 = 702;
const WIN_GAME_MODE: i32 = 710;
const WIN_STUDIO_AUDIO: i32 = 711;
const WIN_FPS: i32 = 712;

/// Active native session whose options are served through NeoDesk's Top Bar Slide-Out Menu.
#[allow(clippy::large_enum_variant)] // created once per launched app/ROM session
pub enum BarMenuSession {
    /// Running native Console ROM.
    Rom {
        /// Persistent per-ROM configuration.
        settings: RomSettings,
        /// Resolved runtime launch plan (including optional `RetroArch` UDP live control port).
        plan: RomLaunchPlan,
        /// Spawned child process.
        child: Child,
    },
    /// Running native Windows application.
    Windows {
        /// Persistent per-app manifest.
        manifest: AppManifest,
        /// Spawned child process.
        child: Child,
    },
}

struct SessionState {
    dirs: XdgDirs,
    revision: u32,
    registered_app_ids: Vec<String>,
    registered_pid: u32,
    paused: bool,
    session: BarMenuSession,
}

impl SessionState {
    fn child_mut(&mut self) -> &mut Child {
        match &mut self.session {
            BarMenuSession::Rom { child, .. } | BarMenuSession::Windows { child, .. } => child,
        }
    }

    const fn restore_game_mode(&self) -> bool {
        match &self.session {
            BarMenuSession::Rom { settings, .. } => settings.game_mode,
            BarMenuSession::Windows { manifest, .. } => manifest.is_game,
        }
    }

    fn expected_app_ids(&self) -> Vec<String> {
        match &self.session {
            BarMenuSession::Rom { plan, .. } => {
                let mut ids = vec![plan.engine_kind.to_ascii_lowercase()];
                if plan.engine_kind == "retroarch" {
                    ids.push("com.libretro.retroarch".to_owned());
                    ids.push("org.libretro.retroarch".to_owned());
                } else if plan.engine_kind.starts_with("dolphin") {
                    ids.push("dolphin-emu".to_owned());
                    ids.push("org.dolphin-emu.dolphin-emu".to_owned());
                } else if plan.engine_kind.starts_with("pcsx2") {
                    ids.push("pcsx2-qt".to_owned());
                    ids.push("net.pcsx2.pcsx2".to_owned());
                    ids.push("org.pcsx2.pcsx2".to_owned());
                } else if plan.engine_kind.starts_with("rpcs3") {
                    ids.push("rpcs3".to_owned());
                    ids.push("net.rpcs3.rpcs3".to_owned());
                } else if plan.engine_kind.starts_with("ryujinx") {
                    ids.push("ryujinx".to_owned());
                    ids.push("app.ryujinx.ryujinx".to_owned());
                } else if plan.engine_kind.starts_with("xenia") {
                    ids.push("xenia_canary".to_owned());
                    ids.push("xenia".to_owned());
                } else if plan.engine_kind.starts_with("duckstation") {
                    ids.push("duckstation-qt".to_owned());
                    ids.push("org.duckstation.duckstation".to_owned());
                } else if plan.engine_kind.eq_ignore_ascii_case("mgba-qt") {
                    ids.push("io.mgba.mgba".to_owned());
                } else if plan.engine_kind.to_ascii_lowercase().starts_with("ppsspp") {
                    ids.push("org.ppsspp.ppsspp".to_owned());
                }
                ids
            }
            BarMenuSession::Windows { manifest, .. } => {
                let mut ids = vec![manifest.app_id.clone()];
                let exe = Path::new(&manifest.executable);
                if let Some(fname) = exe.file_name().and_then(|n| n.to_str()) {
                    ids.push(fname.to_ascii_lowercase());
                }
                if let Some(stem) = exe.file_stem().and_then(|n| n.to_str()) {
                    let s = stem.to_ascii_lowercase();
                    if !ids.contains(&s) {
                        ids.push(s);
                    }
                }
                ids
            }
        }
    }
}

/// Pure DBusMenu tree node helper serialized to `(ia{sv}av)`.
struct Node {
    id: i32,
    props: HashMap<&'static str, Variant>,
    children: Vec<Node>,
}

impl Node {
    fn root(children: Vec<Node>) -> Self {
        let mut props = HashMap::new();
        props.insert("children-display", "submenu".to_variant());
        props.insert("visible", true.to_variant());
        Self { id: 0, props, children }
    }

    fn submenu(id: i32, label: &str, children: Vec<Node>) -> Self {
        let mut props = HashMap::new();
        props.insert("label", label.to_variant());
        props.insert("children-display", "submenu".to_variant());
        props.insert("enabled", true.to_variant());
        props.insert("visible", true.to_variant());
        Self { id, props, children }
    }

    fn item(id: i32, label: &str, enabled: bool) -> Self {
        let mut props = HashMap::new();
        props.insert("label", label.to_variant());
        props.insert("enabled", enabled.to_variant());
        props.insert("visible", true.to_variant());
        Self { id, props, children: Vec::new() }
    }

    fn check(id: i32, label: &str, checked: bool) -> Self {
        let mut props = HashMap::new();
        props.insert("label", label.to_variant());
        props.insert("enabled", true.to_variant());
        props.insert("visible", true.to_variant());
        props.insert("toggle-type", "checkmark".to_variant());
        props.insert("toggle-state", i32::from(checked).to_variant());
        Self { id, props, children: Vec::new() }
    }

    fn radio(id: i32, label: &str, selected: bool) -> Self {
        let mut props = HashMap::new();
        props.insert("label", label.to_variant());
        props.insert("enabled", true.to_variant());
        props.insert("visible", true.to_variant());
        props.insert("toggle-type", "radio".to_variant());
        props.insert("toggle-state", i32::from(selected).to_variant());
        Self { id, props, children: Vec::new() }
    }

    fn separator(id: i32) -> Self {
        let mut props = HashMap::new();
        props.insert("type", "separator".to_variant());
        props.insert("visible", true.to_variant());
        Self { id, props, children: Vec::new() }
    }

    fn find(&self, target_id: i32) -> Option<&Self> {
        if self.id == target_id {
            return Some(self);
        }
        for c in &self.children {
            if let Some(found) = c.find(target_id) {
                return Some(found);
            }
        }
        None
    }

    fn to_variant(&self) -> Variant {
        let dict = glib::VariantDict::new(None);
        for (&k, v) in &self.props {
            dict.insert_value(k, v);
        }
        let props_dict = dict.end();
        let children_vec: Vec<Variant> = self.children.iter().map(|c| Variant::from_variant(&c.to_variant())).collect();
        let children_arr = Variant::array_from_iter::<Variant>(children_vec);
        Variant::tuple_from_iter([self.id.to_variant(), props_dict, children_arr])
    }
}

/// Standard Linux evdev hotkey (`(code, xkb_mods)`) used to control standalone emulators live
/// from NeoDesk's Top Bar Slide-Out Menu when `RetroArch`'s UDP control channel is not active.
#[must_use]
pub fn standalone_hotkey_for(engine_kind: &str, item_id: i32) -> Option<(u32, u32)> {
    const MOD_SHIFT: u32 = 1;
    const MOD_CTRL: u32 = 4;
    const MOD_ALT: u32 = 8;
    const KEY_TAB: u32 = 15;
    const KEY_R: u32 = 19;
    const KEY_P: u32 = 25;
    const KEY_ENTER: u32 = 28;
    const KEY_SPACE: u32 = 57;
    const KEY_F1: u32 = 59;
    const KEY_F2: u32 = 60;
    const KEY_F3: u32 = 61;
    const KEY_F4: u32 = 62;
    const KEY_F5: u32 = 63;
    const KEY_F7: u32 = 65;
    const KEY_F10: u32 = 68;
    const KEY_F11: u32 = 87;
    const KEY_INSERT: u32 = 110;

    let eng = engine_kind.to_ascii_lowercase();
    if eng.starts_with("dolphin") {
        match item_id {
            ROM_SAVE_STATE => Some((KEY_F1, MOD_SHIFT)),
            ROM_LOAD_STATE => Some((KEY_F1, 0)),
            ROM_PAUSE => Some((KEY_F10, 0)),
            ROM_FAST_FORWARD => Some((KEY_TAB, 0)),
            ROM_FULLSCREEN => Some((KEY_ENTER, MOD_ALT)),
            _ => None,
        }
    } else if eng.starts_with("mgba") {
        match item_id {
            ROM_SAVE_STATE => Some((KEY_F1, MOD_SHIFT)),
            ROM_LOAD_STATE => Some((KEY_F1, 0)),
            ROM_PAUSE => Some((KEY_P, MOD_CTRL)),
            ROM_FAST_FORWARD => Some((KEY_TAB, 0)),
            ROM_RESET => Some((KEY_R, MOD_CTRL)),
            ROM_FULLSCREEN => Some((KEY_ENTER, MOD_ALT)),
            _ => None,
        }
    } else if eng.starts_with("pcsx2") || eng.starts_with("duckstation") {
        match item_id {
            ROM_SAVE_STATE => Some((KEY_F1, 0)),
            ROM_LOAD_STATE => Some((KEY_F3, 0)),
            ROM_PAUSE => Some((KEY_SPACE, 0)),
            ROM_FAST_FORWARD => Some((KEY_TAB, 0)),
            ROM_FULLSCREEN => Some((KEY_ENTER, MOD_ALT)),
            _ => None,
        }
    } else if eng.starts_with("ppsspp") {
        match item_id {
            ROM_SAVE_STATE => Some((KEY_F2, 0)),
            ROM_LOAD_STATE => Some((KEY_F4, 0)),
            ROM_FAST_FORWARD => Some((KEY_TAB, 0)),
            ROM_FULLSCREEN => Some((KEY_ENTER, MOD_ALT)),
            _ => None,
        }
    } else if eng == "mame" {
        match item_id {
            ROM_SAVE_STATE => Some((KEY_F7, MOD_SHIFT)),
            ROM_LOAD_STATE => Some((KEY_F7, 0)),
            ROM_PAUSE => Some((KEY_P, 0)),
            ROM_FAST_FORWARD => Some((KEY_INSERT, 0)),
            ROM_RESET => Some((KEY_F3, 0)),
            ROM_FULLSCREEN => Some((KEY_ENTER, MOD_ALT)),
            _ => None,
        }
    } else if eng.starts_with("rpcs3") {
        match item_id {
            ROM_PAUSE => Some((KEY_P, MOD_CTRL)),
            ROM_FULLSCREEN => Some((KEY_ENTER, MOD_ALT)),
            _ => None,
        }
    } else if eng.starts_with("ryujinx") {
        match item_id {
            ROM_PAUSE => Some((KEY_F5, 0)),
            ROM_FULLSCREEN => Some((KEY_F11, 0)),
            _ => None,
        }
    } else if eng.starts_with("xenia") {
        match item_id {
            ROM_PAUSE => Some((KEY_F3, 0)),
            ROM_FULLSCREEN => Some((KEY_F11, 0)),
            _ => None,
        }
    } else if item_id == ROM_FULLSCREEN {
        Some((KEY_ENTER, MOD_ALT))
    } else {
        None
    }
}

#[allow(clippy::too_many_lines)] // Wayland zwp_virtual_keyboard_v1 one-shot hotkey emitter
fn send_wayland_hotkey(code: u32, mods: u32) {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::AsFd;
    use std::process::Command;

    use nix::sys::memfd::{MFdFlags, memfd_create};
    use wayland_client::protocol::{wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
    use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
        zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    };

    #[derive(Default)]
    struct HotkeyState {
        seat: Option<wl_seat::WlSeat>,
        mgr: Option<ZwpVirtualKeyboardManagerV1>,
    }
    impl Dispatch<wl_registry::WlRegistry, ()> for HotkeyState {
        fn event(
            st: &mut Self,
            reg: &wl_registry::WlRegistry,
            ev: wl_registry::Event,
            (): &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { name, interface, .. } = ev {
                if interface == "wl_seat" && st.seat.is_none() {
                    st.seat = Some(reg.bind(name, 1, qh, ()));
                } else if interface == "zwp_virtual_keyboard_manager_v1" && st.mgr.is_none() {
                    st.mgr = Some(reg.bind(name, 1, qh, ()));
                }
            }
        }
    }
    impl Dispatch<wl_seat::WlSeat, ()> for HotkeyState {
        fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        }
    }
    impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for HotkeyState {
        fn event(
            _: &mut Self,
            _: &ZwpVirtualKeyboardManagerV1,
            _: <ZwpVirtualKeyboardManagerV1 as Proxy>::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<ZwpVirtualKeyboardV1, ()> for HotkeyState {
        fn event(
            _: &mut Self,
            _: &ZwpVirtualKeyboardV1,
            _: <ZwpVirtualKeyboardV1 as Proxy>::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    let Ok(conn) = Connection::connect_to_env() else {
        return;
    };
    let mut queue = conn.new_event_queue::<HotkeyState>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut st = HotkeyState::default();
    if queue.roundtrip(&mut st).is_err() {
        return;
    }
    let (Some(seat), Some(mgr)) = (st.seat.clone(), st.mgr.clone()) else {
        return;
    };
    let Ok(out) = Command::new("xkbcli").args(["compile-keymap", "--layout", "us"]).output() else {
        return;
    };
    if !out.status.success() || out.stdout.is_empty() {
        return;
    }
    let mut map = out.stdout;
    if map.last() != Some(&0) {
        map.push(0);
    }
    let Ok(fd) = memfd_create("neodesk-compat-hotkey", MFdFlags::MFD_CLOEXEC) else {
        return;
    };
    let mut file = std::fs::File::from(fd);
    if file.write_all(&map).is_err() || file.seek(SeekFrom::Start(0)).is_err() {
        return;
    }
    let kb = mgr.create_virtual_keyboard(&seat, &qh, ());
    kb.keymap(1, file.as_fd(), u32::try_from(map.len()).unwrap_or(0));
    let _ = queue.roundtrip(&mut st);
    if mods != 0 {
        kb.modifiers(mods, 0, 0, 0);
    }
    kb.key(1, code, 1);
    kb.key(2, code, 0);
    if mods != 0 {
        kb.modifiers(0, 0, 0, 0);
    }
    let _ = queue.roundtrip(&mut st);
    kb.destroy();
    let _ = conn.flush();
}

fn toggle_process_pause(pid: u32, paused: &mut bool) {
    if let Ok(raw) = i32::try_from(pid)
        && raw > 0
    {
        let sig = if *paused { nix::sys::signal::Signal::SIGCONT } else { nix::sys::signal::Signal::SIGSTOP };
        if nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), sig).is_ok() {
            *paused = !*paused;
        }
    }
}

fn resume_if_paused(pid: u32, paused: &mut bool) {
    if *paused
        && let Ok(raw) = i32::try_from(pid)
        && raw > 0
    {
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), nix::sys::signal::Signal::SIGCONT);
        *paused = false;
    }
}

#[allow(clippy::too_many_lines)] // full Game / Display / Controls & Performance / System menu layout
fn build_rom_menu_tree(settings: &RomSettings, engine_kind: &str, has_live_port: bool) -> Node {
    let spec = rom::system_spec(settings.system);
    let can_save = has_live_port || standalone_hotkey_for(engine_kind, ROM_SAVE_STATE).is_some();
    let can_load = has_live_port || standalone_hotkey_for(engine_kind, ROM_LOAD_STATE).is_some();
    let can_ff = has_live_port || standalone_hotkey_for(engine_kind, ROM_FAST_FORWARD).is_some();
    let game_menu = Node::submenu(
        10,
        "Game",
        vec![
            Node::item(ROM_SAVE_STATE, "Save State", can_save),
            Node::item(ROM_LOAD_STATE, "Load State", can_load),
            Node::separator(11),
            Node::item(ROM_PAUSE, "Pause / Resume", true),
            Node::item(ROM_FAST_FORWARD, "Toggle Fast Forward", can_ff),
            Node::item(ROM_SCREENSHOT, "Take Screenshot", true),
            Node::item(ROM_FULLSCREEN, "Toggle Fullscreen", true),
            Node::item(ROM_RESET, "Reset Console", true),
            Node::separator(12),
            Node::check(ROM_PIN, "Pin to All Applications", settings.desktop_entry.is_some()),
            Node::separator(13),
            Node::item(ROM_QUIT, "Quit Game", true),
        ],
    );

    let display_menu = Node::submenu(
        20,
        "Display",
        vec![
            Node::submenu(
                21,
                "Aspect Ratio",
                vec![
                    Node::radio(ROM_ASPECT_AUTO, "Auto / Native", settings.aspect_ratio == AspectRatio::Auto),
                    Node::radio(ROM_ASPECT_43, "4:3 Classic", settings.aspect_ratio == AspectRatio::FourThree),
                    Node::radio(ROM_ASPECT_169, "16:9 Widescreen", settings.aspect_ratio == AspectRatio::SixteenNine),
                    Node::radio(ROM_ASPECT_INT, "Integer Pixels", settings.aspect_ratio == AspectRatio::Integer),
                ],
            ),
            Node::submenu(
                22,
                "Internal Resolution",
                vec![
                    Node::radio(ROM_SCALE_1X, "1× Native", settings.resolution_scale == 1),
                    Node::radio(ROM_SCALE_2X, "2× HD", settings.resolution_scale == 2),
                    Node::radio(ROM_SCALE_3X, "3× 1080p", settings.resolution_scale == 3),
                    Node::radio(ROM_SCALE_4X, "4× 4K", settings.resolution_scale == 4),
                ],
            ),
            Node::submenu(
                23,
                "Visual Filter",
                vec![
                    Node::radio(ROM_FILTER_SHARP, "Sharp Pixels", settings.video_filter == VideoFilter::Sharp),
                    Node::radio(ROM_FILTER_SMOOTH, "Smooth Bilinear", settings.video_filter == VideoFilter::Smooth),
                    Node::radio(ROM_FILTER_CRT, "CRT Scanlines", settings.video_filter == VideoFilter::Crt),
                    Node::radio(ROM_FILTER_LCD, "LCD Handheld", settings.video_filter == VideoFilter::Lcd),
                ],
            ),
            Node::submenu(
                24,
                "Frame Pacing",
                vec![
                    Node::radio(ROM_VSYNC_ADAPTIVE, "Adaptive VRR", settings.vsync == VsyncMode::Adaptive),
                    Node::radio(ROM_VSYNC_LOCKED, "Locked V-Sync", settings.vsync == VsyncMode::Locked),
                    Node::radio(ROM_VSYNC_LOWLAT, "Low Latency", settings.vsync == VsyncMode::LowLatency),
                ],
            ),
            Node::separator(25),
            Node::item(ROM_APPLY_RELAUNCH, "Apply Display Changes & Relaunch", true),
        ],
    );

    let audio_ctrl_menu = Node::submenu(
        30,
        "Controls & Performance",
        vec![
            Node::submenu(
                31,
                "Controller Profile",
                vec![
                    Node::radio(
                        ROM_CTRL_AUTO,
                        "Auto Gamepad",
                        settings.controller_profile == ControllerProfile::AutoGamepad,
                    ),
                    Node::radio(
                        ROM_CTRL_KB,
                        "Keyboard + Mouse",
                        settings.controller_profile == ControllerProfile::KeyboardMouse,
                    ),
                    Node::radio(
                        ROM_CTRL_DPAD,
                        "Classic D-Pad",
                        settings.controller_profile == ControllerProfile::ClassicDpad,
                    ),
                ],
            ),
            Node::separator(32),
            Node::check(ROM_GAME_MODE, "NeoDesk Game Mode", settings.game_mode),
            Node::check(ROM_REWIND, "Gameplay Rewind", settings.rewind_enabled),
            Node::check(ROM_MUTE, "Mute Audio", settings.mute),
            Node::check(ROM_FPS, "Performance Overlay (FPS)", settings.show_fps_overlay),
        ],
    );

    let system_menu = Node::submenu(
        40,
        "System",
        vec![
            Node::item(41, &format!("{} ({})", settings.display_name, spec.name), false),
            Node::separator(42),
            Node::item(ROM_OPEN_SAVES, "Open Saves Folder", true),
            Node::item(ROM_OPEN_FIRMWARE, "Console Firmware & Systems…", true),
        ],
    );

    Node::root(vec![game_menu, display_menu, audio_ctrl_menu, system_menu])
}

fn build_windows_menu_tree(manifest: &AppManifest) -> Node {
    let app_menu = Node::submenu(
        50,
        "App",
        vec![
            Node::item(51, &manifest.name, false),
            Node::separator(52),
            Node::item(WIN_OPEN_FOLDER, "Open App Folder", true),
            Node::check(WIN_PIN, "Pin to All Applications", manifest.desktop_entry.is_some()),
            Node::item(WIN_REPAIR, "Repair App Runtime", true),
            Node::separator(53),
            Node::item(WIN_APPLY_RELAUNCH, "Apply Settings & Relaunch", true),
            Node::item(WIN_QUIT, "Close Application", true),
        ],
    );

    let display_menu = Node::submenu(
        60,
        "Display",
        vec![
            Node::submenu(
                61,
                "Display Pipeline",
                vec![
                    Node::radio(
                        WIN_DRV_WAYLAND,
                        "Direct Render (Recommended)",
                        manifest.driver == GraphicsDriver::Wayland,
                    ),
                    Node::radio(WIN_DRV_X11, "Legacy Display Mode", manifest.driver == GraphicsDriver::X11),
                ],
            ),
            Node::submenu(
                62,
                "App Scaling",
                vec![
                    Node::radio(WIN_DPI_AUTO, "Auto (Match Display)", manifest.dpi == 0),
                    Node::radio(WIN_DPI_100, "100%", manifest.dpi == 96),
                    Node::radio(WIN_DPI_125, "125%", manifest.dpi == 120),
                    Node::radio(WIN_DPI_150, "150%", manifest.dpi == 144),
                    Node::radio(WIN_DPI_200, "200%", manifest.dpi == 192),
                ],
            ),
            Node::separator(63),
            Node::item(WIN_APPLY_RELAUNCH, "Apply & Relaunch", true),
        ],
    );

    let perf_menu = Node::submenu(
        70,
        "Performance",
        vec![
            Node::submenu(
                71,
                "Performance Mode",
                vec![
                    Node::radio(WIN_ENGINE_DESKTOP, "Standard Desktop", manifest.engine == WindowsEngine::Wine11),
                    Node::radio(
                        WIN_ENGINE_GAMING,
                        "High-Performance Gaming",
                        manifest.engine == WindowsEngine::GeProton,
                    ),
                ],
            ),
            Node::separator(72),
            Node::check(WIN_GAME_MODE, "NeoDesk Game Mode", manifest.is_game),
            Node::check(WIN_STUDIO_AUDIO, "Low-Latency Studio Audio", manifest.realtime_audio),
            Node::check(WIN_FPS, "Performance Overlay (FPS)", manifest.show_fps_overlay),
        ],
    );

    Node::root(vec![app_menu, display_menu, perf_menu])
}

fn build_current_tree(state: &SessionState) -> Node {
    match &state.session {
        BarMenuSession::Rom { settings, plan, .. } => {
            build_rom_menu_tree(settings, plan.engine_kind, plan.live_control_port.is_some())
        }
        BarMenuSession::Windows { manifest, .. } => build_windows_menu_tree(manifest),
    }
}

fn register_with_bar(conn: &gio::DBusConnection, pid: u32, app_ids: &[String]) {
    if pid > 0 {
        let params = (pid, "", DBUSMENU_PATH).to_variant();
        let _ = conn.call_sync(
            Some(BAR_MENUBAR_BUS),
            BAR_MENUBAR_PATH,
            BAR_MENUBAR_BUS,
            "SetPidMenu",
            Some(&params),
            None,
            gio::DBusCallFlags::NONE,
            1000,
            gio::Cancellable::NONE,
        );
    }
    for app_id in app_ids {
        if !app_id.is_empty() {
            let params = (app_id.as_str(), "", DBUSMENU_PATH).to_variant();
            let _ = conn.call_sync(
                Some(BAR_MENUBAR_BUS),
                BAR_MENUBAR_PATH,
                BAR_MENUBAR_BUS,
                "SetAppMenu",
                Some(&params),
                None,
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
            );
        }
    }
}

fn unregister_from_bar(conn: &gio::DBusConnection, pid: u32, app_ids: &[String]) {
    if pid > 0 {
        let _ = conn.call_sync(
            Some(BAR_MENUBAR_BUS),
            BAR_MENUBAR_PATH,
            BAR_MENUBAR_BUS,
            "ClearPidMenu",
            Some(&(pid,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            500,
            gio::Cancellable::NONE,
        );
    }
    for app_id in app_ids {
        if !app_id.is_empty() {
            let _ = conn.call_sync(
                Some(BAR_MENUBAR_BUS),
                BAR_MENUBAR_PATH,
                BAR_MENUBAR_BUS,
                "ClearAppMenu",
                Some(&(app_id.as_str(),).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                500,
                gio::Cancellable::NONE,
            );
        }
    }
}

#[allow(clippy::too_many_lines)] // dispatches all ROM and Windows menu item IDs cleanly
fn handle_menu_click(state: &mut SessionState, conn: &gio::DBusConnection, item_id: i32) -> bool {
    let mut should_exit = false;
    match &mut state.session {
        BarMenuSession::Rom { settings, plan, child } => {
            let live_cmd = match item_id {
                ROM_SAVE_STATE => Some("SAVE_STATE"),
                ROM_LOAD_STATE => Some("LOAD_STATE"),
                ROM_PAUSE => Some("PAUSE_TOGGLE"),
                ROM_FAST_FORWARD => Some("FAST_FORWARD"),
                ROM_SCREENSHOT => Some("SCREENSHOT"),
                ROM_FULLSCREEN => Some("FULLSCREEN_TOGGLE"),
                ROM_RESET => Some("RESET"),
                _ => None,
            };
            if let Some(cmd) = live_cmd {
                if let Some(port) = plan.live_control_port {
                    let _ = rom::send_live_command(port, cmd);
                    return false;
                }
                if item_id == ROM_SCREENSHOT {
                    let argv = vec!["neodesk".to_owned(), "screenshot".to_owned()];
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                    return false;
                }
                if let Some((code, mods)) = standalone_hotkey_for(plan.engine_kind, item_id) {
                    send_wayland_hotkey(code, mods);
                    return false;
                }
                if item_id == ROM_PAUSE {
                    toggle_process_pause(child.id(), &mut state.paused);
                    return false;
                }
                if item_id == ROM_RESET {
                    resume_if_paused(child.id(), &mut state.paused);
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Ok((new_child, new_plan)) = spawn_rom_child(&state.dirs, settings) {
                        let old_pid = state.registered_pid;
                        state.registered_pid = new_child.id();
                        *child = new_child;
                        *plan = new_plan;
                        unregister_from_bar(conn, old_pid, &[]);
                        register_with_bar(conn, state.registered_pid, &state.registered_app_ids);
                    }
                    return false;
                }
                return false;
            }
            match item_id {
                ROM_PIN => {
                    if settings.desktop_entry.is_some() {
                        let _ = rom::unpin_rom_from_applications(&state.dirs, settings);
                    } else {
                        let _ = rom::pin_rom_to_applications(&state.dirs, settings);
                    }
                }
                ROM_QUIT => {
                    resume_if_paused(child.id(), &mut state.paused);
                    if let Some(port) = plan.live_control_port {
                        let _ = rom::send_live_command(port, "QUIT");
                    }
                    let _ = child.kill();
                    should_exit = true;
                }
                ROM_ASPECT_AUTO => settings.aspect_ratio = AspectRatio::Auto,
                ROM_ASPECT_43 => settings.aspect_ratio = AspectRatio::FourThree,
                ROM_ASPECT_169 => settings.aspect_ratio = AspectRatio::SixteenNine,
                ROM_ASPECT_INT => settings.aspect_ratio = AspectRatio::Integer,
                ROM_SCALE_1X => settings.resolution_scale = 1,
                ROM_SCALE_2X => settings.resolution_scale = 2,
                ROM_SCALE_3X => settings.resolution_scale = 3,
                ROM_SCALE_4X => settings.resolution_scale = 4,
                ROM_FILTER_SHARP => settings.video_filter = VideoFilter::Sharp,
                ROM_FILTER_SMOOTH => settings.video_filter = VideoFilter::Smooth,
                ROM_FILTER_CRT => settings.video_filter = VideoFilter::Crt,
                ROM_FILTER_LCD => settings.video_filter = VideoFilter::Lcd,
                ROM_VSYNC_ADAPTIVE => settings.vsync = VsyncMode::Adaptive,
                ROM_VSYNC_LOCKED => settings.vsync = VsyncMode::Locked,
                ROM_VSYNC_LOWLAT => settings.vsync = VsyncMode::LowLatency,
                ROM_CTRL_AUTO => settings.controller_profile = ControllerProfile::AutoGamepad,
                ROM_CTRL_KB => settings.controller_profile = ControllerProfile::KeyboardMouse,
                ROM_CTRL_DPAD => settings.controller_profile = ControllerProfile::ClassicDpad,
                ROM_REWIND => settings.rewind_enabled = !settings.rewind_enabled,
                ROM_MUTE => {
                    settings.mute = !settings.mute;
                    if let Some(port) = plan.live_control_port {
                        let _ = rom::send_live_command(port, "MUTE");
                    }
                }
                ROM_GAME_MODE => {
                    settings.game_mode = !settings.game_mode;
                    set_compositor_game_mode(settings.game_mode);
                }
                ROM_FPS => settings.show_fps_overlay = !settings.show_fps_overlay,
                ROM_OPEN_SAVES => {
                    let dir = rom::rom_data_dir(&state.dirs, &settings.rom_id).join("saves");
                    let _ = std::fs::create_dir_all(&dir);
                    let argv = vec!["xdg-open".to_owned(), dir.to_string_lossy().into_owned()];
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                }
                ROM_OPEN_FIRMWARE => {
                    let argv = vec!["neodesk-compat".to_owned()];
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                }
                ROM_APPLY_RELAUNCH => {
                    resume_if_paused(child.id(), &mut state.paused);
                    let _ = rom::save_rom_settings(&state.dirs, settings);
                    if let Some(port) = plan.live_control_port {
                        let _ = rom::send_live_command(port, "QUIT");
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Ok((new_child, new_plan)) = spawn_rom_child(&state.dirs, settings) {
                        let old_pid = state.registered_pid;
                        state.registered_pid = new_child.id();
                        *child = new_child;
                        *plan = new_plan;
                        unregister_from_bar(conn, old_pid, &[]);
                        register_with_bar(conn, state.registered_pid, &state.registered_app_ids);
                    }
                }
                _ => return false,
            }
            let _ = rom::save_rom_settings(&state.dirs, settings);
        }
        BarMenuSession::Windows { manifest, child } => {
            match item_id {
                WIN_OPEN_FOLDER => {
                    let target = manifest
                        .working_dir
                        .clone()
                        .unwrap_or_else(|| prefix_dir(&state.dirs, &manifest.app_id).join("pfx/drive_c"));
                    let argv = vec!["xdg-open".to_owned(), target.to_string_lossy().into_owned()];
                    let _ = launching::spawn::<std::hash::RandomState>(&argv, None);
                }
                WIN_PIN => {
                    if let Some(desktop) = manifest.desktop_entry.take() {
                        let _ = std::fs::remove_file(desktop);
                        let _ = save_windows_settings(&state.dirs, manifest);
                    } else {
                        let _ = pin_windows_app(&state.dirs, manifest);
                    }
                }
                WIN_REPAIR => {
                    let _ = repair_installed_app(&state.dirs, &manifest.app_id);
                }
                WIN_QUIT => {
                    let _ = child.kill();
                    should_exit = true;
                }
                WIN_DRV_WAYLAND => manifest.driver = GraphicsDriver::Wayland,
                WIN_DRV_X11 => manifest.driver = GraphicsDriver::X11,
                WIN_DPI_AUTO => manifest.dpi = 0,
                WIN_DPI_100 => manifest.dpi = 96,
                WIN_DPI_125 => manifest.dpi = 120,
                WIN_DPI_150 => manifest.dpi = 144,
                WIN_DPI_200 => manifest.dpi = 192,
                WIN_ENGINE_DESKTOP => manifest.engine = WindowsEngine::Wine11,
                WIN_ENGINE_GAMING => manifest.engine = WindowsEngine::GeProton,
                WIN_GAME_MODE => {
                    manifest.is_game = !manifest.is_game;
                    set_compositor_game_mode(manifest.is_game);
                }
                WIN_STUDIO_AUDIO => manifest.realtime_audio = !manifest.realtime_audio,
                WIN_FPS => manifest.show_fps_overlay = !manifest.show_fps_overlay,
                WIN_APPLY_RELAUNCH => {
                    let _ = save_windows_settings(&state.dirs, manifest);
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Ok(new_child) = spawn_windows_child(&state.dirs, manifest) {
                        let old_pid = state.registered_pid;
                        state.registered_pid = new_child.id();
                        *child = new_child;
                        unregister_from_bar(conn, old_pid, &[]);
                        register_with_bar(conn, state.registered_pid, &state.registered_app_ids);
                    }
                }
                _ => return false,
            }
            let _ = save_windows_settings(&state.dirs, manifest);
        }
    }

    state.revision = state.revision.saturating_add(1);
    let _ = conn.emit_signal(
        None,
        DBUSMENU_PATH,
        DBUSMENU_IFACE,
        "LayoutUpdated",
        Some(&(state.revision, 0_i32).to_variant()),
    );
    should_exit
}

/// Attach `session` cleanly to NeoDesk's existing Top Bar Slide-Out Menu Bar Tray (`org.neodesk.Bar.MenuBar`).
///
/// Holds `app` alive cleanly with ZERO extra windows until the launched Windows app or Console ROM
/// exits, then unregisters the menu and restores compositor Game Mode.
pub fn attach_to_bar_menu(app: &gtk::Application, dirs: &XdgDirs, session: BarMenuSession) {
    let hold_guard = Rc::new(RefCell::new(Some(app.hold())));
    let initial_pid = match &session {
        BarMenuSession::Rom { child, .. } | BarMenuSession::Windows { child, .. } => child.id(),
    };
    let mut initial = SessionState {
        dirs: dirs.clone(),
        revision: 1,
        registered_app_ids: Vec::new(),
        registered_pid: initial_pid,
        paused: false,
        session,
    };
    initial.registered_app_ids = initial.expected_app_ids();
    let state = Rc::new(RefCell::new(initial));

    let conn_opt = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    let mut reg_id_opt = None;

    if let Some(ref conn) = conn_opt
        && let Ok(node_info) = gio::DBusNodeInfo::for_xml(DBUSMENU_XML)
        && let Some(iface_info) = node_info.lookup_interface(DBUSMENU_IFACE)
    {
        let st_dbus = Rc::clone(&state);
        let guard_dbus = Rc::clone(&hold_guard);
        let app_dbus = app.clone();
        let reg = conn.register_object(DBUSMENU_PATH, &iface_info).method_call(
            move |conn, _sender, _obj, _iface, method, params, invocation| match method {
                "GetLayout" => {
                    let parent_id = params.child_value(0).get::<i32>().unwrap_or(0);
                    let st = st_dbus.borrow();
                    let tree = build_current_tree(&st);
                    let node = tree.find(parent_id).unwrap_or(&tree);
                    let reply = Variant::tuple_from_iter([st.revision.to_variant(), node.to_variant()]);
                    invocation.return_value(Some(&reply));
                }
                "AboutToShow" => {
                    invocation.return_value(Some(&(false,).to_variant()));
                }
                "Event" => {
                    let id = params.child_value(0).get::<i32>().unwrap_or(0);
                    let kind = params.child_value(1).get::<String>().unwrap_or_default();
                    invocation.return_value(None);
                    if kind == "clicked" {
                        let should_exit = handle_menu_click(&mut st_dbus.borrow_mut(), &conn, id);
                        if should_exit {
                            let st = st_dbus.borrow();
                            unregister_from_bar(&conn, st.registered_pid, &st.registered_app_ids);
                            if st.restore_game_mode() {
                                set_compositor_game_mode(false);
                            }
                            guard_dbus.borrow_mut().take();
                            if app_dbus.windows().is_empty() {
                                app_dbus.quit();
                            }
                        }
                    }
                }
                _ => invocation.return_value(None),
            },
        );
        if let Ok(id) = reg.build() {
            reg_id_opt = Some(id);
            let st = state.borrow();
            register_with_bar(conn, st.registered_pid, &st.registered_app_ids);
        }
    }

    // Monitor child process gently (500 ms interval) and release hold guard cleanly on exit.
    let reg_holder = Rc::new(RefCell::new(reg_id_opt));
    let app_exit = app.clone();
    glib::timeout_add_local(Duration::from_millis(500), move || {
        let exited = {
            let mut st = state.borrow_mut();
            matches!(st.child_mut().try_wait(), Ok(Some(_)) | Err(_))
        };
        if exited {
            let st = state.borrow();
            if let Some(ref conn) = conn_opt {
                unregister_from_bar(conn, st.registered_pid, &st.registered_app_ids);
                if let Some(id) = reg_holder.borrow_mut().take() {
                    let _ = conn.unregister_object(id);
                }
            }
            if st.restore_game_mode() {
                set_compositor_game_mode(false);
            }
            if let BarMenuSession::Windows { manifest, .. } = &st.session {
                crate::open_files::refresh_later(&manifest.app_id); // it may have registered types in its settings
            }
            hold_guard.borrow_mut().take();
            if app_exit.windows().is_empty() {
                app_exit.quit();
            }
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbusmenu_nodes_always_mark_enabled_and_visible_for_bar_tray() {
        let tree = Node::root(vec![Node::submenu(
            10,
            "App",
            vec![
                Node::item(11, "Open", true),
                Node::check(12, "Game Mode", true),
                Node::radio(13, "100%", true),
                Node::separator(14),
            ],
        )]);
        assert_eq!(tree.props.get("children-display").and_then(Variant::get::<String>).as_deref(), Some("submenu"));
        assert_eq!(tree.props.get("visible").and_then(Variant::get::<bool>), Some(true));

        let sub = &tree.children[0];
        assert_eq!(sub.props.get("enabled").and_then(Variant::get::<bool>), Some(true));
        assert_eq!(sub.props.get("visible").and_then(Variant::get::<bool>), Some(true));

        for child in &sub.children {
            assert_eq!(child.props.get("visible").and_then(Variant::get::<bool>), Some(true));
        }
        assert_eq!(sub.children[1].props.get("enabled").and_then(Variant::get::<bool>), Some(true));
        assert_eq!(sub.children[2].props.get("enabled").and_then(Variant::get::<bool>), Some(true));
    }

    #[test]
    fn standalone_emulators_have_live_hotkeys() {
        assert!(standalone_hotkey_for("dolphin-emu", ROM_SAVE_STATE).is_some());
        assert!(standalone_hotkey_for("pcsx2-qt", ROM_LOAD_STATE).is_some());
        assert!(standalone_hotkey_for("ppsspp", ROM_FAST_FORWARD).is_some());
        assert!(standalone_hotkey_for("mgba-qt", ROM_RESET).is_some());
    }
}
