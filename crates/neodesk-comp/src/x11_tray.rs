// SPDX-License-Identifier: MIT
// Copyright (c) 2027 Randy Northrup

//! Native X11 system tray host (`_NET_SYSTEM_TRAY_S<screen>` + `XEmbed` → `org.kde.StatusNotifierItem`).
//!
//! Classic X11 applications (GTK 3 `GtkStatusIcon`, Qt/Tk apps, and Windows apps configured with
//! Wine's X11 graphics driver) look for an owner of `_NET_SYSTEM_TRAY_S0` and embed their tray
//! icons using `XEmbed`. Without an owner, Linux apps get no icon and Wine falls back to a floating
//! `explorer.exe` window below the bar (`#474`).
//!
//! This module owns `_NET_SYSTEM_TRAY_S<screen>` directly inside `neodesk-comp` as soon as
//! `XWayland` comes up, embeds each docked X11 icon into a manually redirected off-screen container
//! (`Composite::redirect_window(MANUAL)`), watches repaints via `XDamage`, publishes each icon as a
//! standard `org.kde.StatusNotifierItem` on the session D-Bus (re-registering automatically if the
//! bar restarts), and forwards clicks and wheel scrolls from the bar back to the X11 icon window.

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use futures_channel::mpsc;
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::damage::{ConnectionExt as _, Damage, ReportLevel};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{ConnectionExt as _, Region};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ButtonPressEvent, ButtonReleaseEvent,
    ChangeWindowAttributesAux, ClientMessageEvent, Colormap, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, ENTER_NOTIFY_EVENT, EnterNotifyEvent, EventMask, ImageFormat, KeyButMask, MOTION_NOTIFY_EVENT,
    NotifyDetail, NotifyMode, PropMode, Rectangle, Screen, SetMode, StackMode, VisualClass, Visualid, Window,
    WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};
use zbus::{Connection, MatchRule, MessageStream};

const SYSTEM_TRAY_REQUEST_DOCK: u32 = 0;
const SYSTEM_TRAY_ORIENTATION_HORZ: u32 = 0;
const XEMBED_EMBEDDED_NOTIFY: u32 = 0;
const XEMBED_VERSION: u32 = 0;
const XEMBED_MAPPED: u32 = 1;
const MIN_EMBED_PX: u16 = 16;
const MAX_EMBED_PX: u16 = 64;
const BASE_EMBED_PX: u16 = 24;
const MAX_WM_ICON_SIDE: u32 = 256;

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";

/// Single ARGB32 icon frame in network byte order (`[A, R, G, B]` per pixel), matching `StatusNotifierItem.IconPixmap`.
type SniPixmap = (i32, i32, Vec<u8>);

/// Logical output geometry and usable work area (excluding panels/bars) used to anchor X11 tray clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputWorkArea {
    /// Full logical output rectangle `(x, y, width, height)`.
    pub output: (i32, i32, i32, i32),
    /// Usable logical work area `(x, y, width, height)` outside exclusive bars/panels.
    pub usable: (i32, i32, i32, i32),
}

/// Handle to the background X11 system tray host tied to the active `XWayland` server.
#[derive(Debug)]
pub struct X11TrayHost {
    conn: Arc<RustConnection>,
    selection_win: Window,
    wake_atom: Atom,
    commands: Arc<Mutex<VecDeque<X11Command>>>,
    owned_windows: Arc<Mutex<HashSet<Window>>>,
    scale: Arc<AtomicU32>,
    work_areas: Arc<Mutex<Vec<OutputWorkArea>>>,
}

impl X11TrayHost {
    /// Start hosting `_NET_SYSTEM_TRAY_S<screen>` on the X server at `display`.
    ///
    /// # Errors
    /// Returns an error if connecting to the X server, acquiring the tray selection, or spawning
    /// the background worker threads fails.
    pub fn start(display: &str) -> Result<Self, Box<dyn Error>> {
        let (conn, screen_num) = RustConnection::connect(Some(display))?;
        let screen = conn.setup().roots.get(screen_num).ok_or("X server reported no screen")?.clone();
        let conn = Arc::new(conn);

        // Negotiate required extensions up front so every later request is valid.
        conn.composite_query_version(0, 4)?.reply()?;
        conn.xfixes_query_version(4, 0)?.reply()?;
        let _ = conn.damage_query_version(1, 1)?.reply()?;
        let has_xtest = conn.xtest_get_version(2, 1).ok().and_then(|c| c.reply().ok()).is_some();
        let empty_region = conn.generate_id()?;
        conn.xfixes_create_region(empty_region, &[])?.check()?;

        let atoms = TrayAtoms::intern(&conn, screen_num)?;
        let argb_visual = find_argb32_visual(&screen);
        let argb_colormap = if let Some(visual) = argb_visual {
            let cmap = conn.generate_id()?;
            conn.create_colormap(ColormapAlloc::NONE, cmap, screen.root, visual)?.check()?;
            Some(cmap)
        } else {
            None
        };

        let selection_win = create_selection_owner(&conn, &screen, argb_visual, argb_colormap)?;
        set_selection_properties(&conn, selection_win, &atoms, argb_visual.unwrap_or(screen.root_visual))?;
        conn.set_selection_owner(selection_win, atoms.selection, CURRENT_TIME)?.check()?;
        let owner = conn.get_selection_owner(atoms.selection)?.reply()?.owner;
        if owner != selection_win {
            let _ = conn.destroy_window(selection_win);
            if let Some(cmap) = argb_colormap {
                let _ = conn.free_colormap(cmap);
            }
            return Err("could not acquire _NET_SYSTEM_TRAY selection".into());
        }

        // Announce MANAGER on the root window so already-running X11 clients discover the tray.
        let manager_msg = ClientMessageEvent::new(
            32,
            screen.root,
            atoms.manager,
            [CURRENT_TIME, atoms.selection, selection_win, 0, 0],
        );
        conn.send_event(false, screen.root, EventMask::STRUCTURE_NOTIFY, manager_msg)?.check()?;
        conn.flush()?;

        let owned_windows = Arc::new(Mutex::new(HashSet::from([selection_win])));
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let scale = Arc::new(AtomicU32::new(1));
        let work_areas = Arc::new(Mutex::new(Vec::new()));
        let (dbus_tx, dbus_rx) = mpsc::unbounded();

        let wake =
            X11Wake { conn: Arc::clone(&conn), selection_win, wake_atom: atoms.wake, commands: Arc::clone(&commands) };
        let dbus_wake = wake.clone();
        thread::Builder::new().name("x11-tray-dbus".to_owned()).spawn(move || {
            run_dbus_loop(dbus_rx, dbus_wake);
        })?;

        let worker = X11Worker {
            conn: Arc::clone(&conn),
            root: screen.root,
            screen_width: screen.width_in_pixels,
            screen_height: screen.height_in_pixels,
            root_depth: screen.root_depth,
            root_visual: screen.root_visual,
            argb_visual,
            argb_colormap,
            empty_region,
            has_xtest,
            selection_win,
            atoms,
            commands: Arc::clone(&commands),
            owned_windows: Arc::clone(&owned_windows),
            scale: Arc::clone(&scale),
            work_areas: Arc::clone(&work_areas),
            dbus_tx,
            icons: HashMap::new(),
            containers: HashMap::new(),
            damages: HashMap::new(),
        };
        thread::Builder::new().name("x11-tray-x11".to_owned()).spawn(move || {
            worker.run();
        })?;

        Ok(Self { conn, selection_win, wake_atom: atoms.wake, commands, owned_windows, scale, work_areas })
    }

    /// Returns `true` if `window` is a tray selection/container window or an embedded tray icon
    /// managed by this host and must not be mapped onto the desktop by `X11Wm`.
    #[must_use]
    pub fn owns_window(&self, window: Window) -> bool {
        self.owned_windows.lock().is_ok_and(|set| set.contains(&window))
    }

    /// Update the integer `XWayland` scale factor (`1..=4`) used to convert logical coordinates from
    /// the bar into X11 root coordinates and default icon sizes.
    pub fn set_scale(&self, scale: u32) {
        self.scale.store(scale.clamp(1, 4), Ordering::Release);
    }

    /// Update the per-output usable work areas (excluding panels/bars) so tray click coordinates
    /// land just outside the bar rather than behind it.
    pub fn set_work_areas(&self, areas: Vec<OutputWorkArea>) {
        if let Ok(mut guard) = self.work_areas.lock() {
            *guard = areas;
        }
    }
}

impl Drop for X11TrayHost {
    fn drop(&mut self) {
        if let Ok(mut queue) = self.commands.lock() {
            queue.push_back(X11Command::Shutdown);
        }
        let wake = ClientMessageEvent::new(32, self.selection_win, self.wake_atom, [0_u32; 5]);
        let _ = self.conn.send_event(false, self.selection_win, EventMask::NO_EVENT, wake);
        let _ = self.conn.flush();
    }
}

#[derive(Clone)]
struct X11Wake {
    conn: Arc<RustConnection>,
    selection_win: Window,
    wake_atom: Atom,
    commands: Arc<Mutex<VecDeque<X11Command>>>,
}

impl X11Wake {
    fn send(&self, cmd: X11Command) {
        if let Ok(mut queue) = self.commands.lock() {
            queue.push_back(cmd);
        }
        let wake = ClientMessageEvent::new(32, self.selection_win, self.wake_atom, [0_u32; 5]);
        let _ = self.conn.send_event(false, self.selection_win, EventMask::NO_EVENT, wake);
        let _ = self.conn.flush();
    }
}

#[derive(Debug)]
enum X11Command {
    Click { win: Window, button: u8, x: i32, y: i32 },
    Scroll { win: Window, delta: i32, vertical: bool },
    Shutdown,
}

#[derive(Debug)]
enum DbusCommand {
    Add { win: Window, id: String, title: String, active: bool, pixmap: Option<SniPixmap> },
    UpdateIcon { win: Window, pixmap: SniPixmap },
    UpdateMeta { win: Window, title: String, active: bool },
    Remove { win: Window },
}

#[derive(Debug, Clone, Copy)]
struct TrayAtoms {
    selection: Atom,
    opcode: Atom,
    orientation: Atom,
    visual: Atom,
    icon_size: Atom,
    manager: Atom,
    xembed: Atom,
    xembed_info: Atom,
    net_wm_name: Atom,
    net_wm_icon: Atom,
    utf8_string: Atom,
    wm_name: Atom,
    wm_class: Atom,
    wm_normal_hints: Atom,
    wake: Atom,
}

impl TrayAtoms {
    fn intern(conn: &RustConnection, screen_num: usize) -> Result<Self, Box<dyn Error>> {
        let sel_name = format!("_NET_SYSTEM_TRAY_S{screen_num}");
        let intern = |name: &[u8]| -> Result<Atom, Box<dyn Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        Ok(Self {
            selection: intern(sel_name.as_bytes())?,
            opcode: intern(b"_NET_SYSTEM_TRAY_OPCODE")?,
            orientation: intern(b"_NET_SYSTEM_TRAY_ORIENTATION")?,
            visual: intern(b"_NET_SYSTEM_TRAY_VISUAL")?,
            icon_size: intern(b"_NET_SYSTEM_TRAY_ICON_SIZE")?,
            manager: intern(b"MANAGER")?,
            xembed: intern(b"_XEMBED")?,
            xembed_info: intern(b"_XEMBED_INFO")?,
            net_wm_name: intern(b"_NET_WM_NAME")?,
            net_wm_icon: intern(b"_NET_WM_ICON")?,
            utf8_string: intern(b"UTF8_STRING")?,
            wm_name: AtomEnum::WM_NAME.into(),
            wm_class: AtomEnum::WM_CLASS.into(),
            wm_normal_hints: AtomEnum::WM_NORMAL_HINTS.into(),
            wake: intern(b"_NEODESK_TRAY_WAKE")?,
        })
    }
}

struct DockedIcon {
    container: Window,
    damage: Damage,
    depth: u8,
    width: u16,
    height: u16,
    title: String,
    active: bool,
    last_pixmap: Option<SniPixmap>,
}

struct X11Worker {
    conn: Arc<RustConnection>,
    root: Window,
    screen_width: u16,
    screen_height: u16,
    root_depth: u8,
    root_visual: Visualid,
    argb_visual: Option<Visualid>,
    argb_colormap: Option<Colormap>,
    empty_region: Region,
    has_xtest: bool,
    selection_win: Window,
    atoms: TrayAtoms,
    commands: Arc<Mutex<VecDeque<X11Command>>>,
    owned_windows: Arc<Mutex<HashSet<Window>>>,
    scale: Arc<AtomicU32>,
    work_areas: Arc<Mutex<Vec<OutputWorkArea>>>,
    dbus_tx: mpsc::UnboundedSender<DbusCommand>,
    icons: HashMap<Window, DockedIcon>,
    containers: HashMap<Window, Window>,
    damages: HashMap<Damage, Window>,
}

impl X11Worker {
    fn run(mut self) {
        let mut dirty_icons: HashSet<Window> = HashSet::new();
        while let Ok(first) = self.conn.wait_for_event() {
            if !self.handle_event(&first, &mut dirty_icons) {
                break;
            }
            // Coalesce bursts of DamageNotify/PropertyNotify events before reading pixmaps.
            while let Ok(Some(next)) = self.conn.poll_for_event() {
                if !self.handle_event(&next, &mut dirty_icons) {
                    self.cleanup();
                    return;
                }
            }
            for win in dirty_icons.drain() {
                self.refresh_icon_pixmap(win);
            }
            let _ = self.conn.flush();
        }
        self.cleanup();
    }

    fn handle_event(&mut self, event: &Event, dirty: &mut HashSet<Window>) -> bool {
        match event {
            Event::ClientMessage(msg) => {
                if msg.window == self.selection_win && msg.type_ == self.atoms.wake {
                    return self.drain_commands();
                }
                if msg.window == self.selection_win && msg.type_ == self.atoms.opcode {
                    let data = msg.data.as_data32();
                    if data[1] == SYSTEM_TRAY_REQUEST_DOCK && data[2] != NONE {
                        self.dock_icon(data[2]);
                    }
                }
            }
            Event::DamageNotify(ev) => {
                let _ = self.conn.damage_subtract(ev.damage, NONE, NONE);
                if let Some(&win) = self.damages.get(&ev.damage) {
                    dirty.insert(win);
                }
            }
            Event::PropertyNotify(ev) => {
                if self.icons.contains_key(&ev.window) {
                    self.handle_property_change(ev.window, ev.atom, dirty);
                }
            }
            Event::DestroyNotify(ev) => {
                if self.icons.contains_key(&ev.window) {
                    self.undock_icon(ev.window, false);
                }
            }
            Event::ReparentNotify(ev) => {
                if let Some(icon) = self.icons.get(&ev.window)
                    && ev.parent != icon.container
                {
                    self.undock_icon(ev.window, false);
                }
            }
            Event::UnmapNotify(ev) => {
                if !ev.from_configure && self.icons.contains_key(&ev.window) {
                    self.set_icon_active(ev.window, false);
                }
            }
            Event::MapNotify(ev) => {
                if self.icons.contains_key(&ev.window) {
                    self.set_icon_active(ev.window, true);
                    dirty.insert(ev.window);
                }
            }
            Event::MapRequest(ev) => {
                if self.icons.contains_key(&ev.window) {
                    let _ = self.conn.map_window(ev.window);
                    self.set_icon_active(ev.window, true);
                    dirty.insert(ev.window);
                }
            }
            Event::ConfigureRequest(ev) => {
                if let Some(icon) = self.icons.get_mut(&ev.window) {
                    let (w, h) = clamp_icon_size(ev.width, ev.height, icon.width, icon.height);
                    icon.width = w;
                    icon.height = h;
                    let container = icon.container;
                    let _ = self.conn.configure_window(
                        container,
                        &ConfigureWindowAux::new().width(u32::from(w)).height(u32::from(h)),
                    );
                    let _ = self.conn.configure_window(
                        ev.window,
                        &ConfigureWindowAux::new().x(0).y(0).width(u32::from(w)).height(u32::from(h)).border_width(0),
                    );
                    dirty.insert(ev.window);
                }
            }
            Event::ConfigureNotify(ev) => {
                if self.icons.contains_key(&ev.window) {
                    dirty.insert(ev.window);
                }
            }
            Event::SelectionClear(ev) if ev.selection == self.atoms.selection => {
                return false;
            }
            _ => {}
        }
        true
    }

    fn drain_commands(&mut self) -> bool {
        let pending: Vec<X11Command> = match self.commands.lock() {
            Ok(mut queue) => queue.drain(..).collect(),
            Err(_) => return false,
        };
        for cmd in pending {
            match cmd {
                X11Command::Click { win, button, x, y } => self.deliver_click(win, button, x, y),
                X11Command::Scroll { win, delta, vertical } => self.deliver_scroll(win, delta, vertical),
                X11Command::Shutdown => return false,
            }
        }
        true
    }

    fn create_icon_container(
        &self,
        client_win: Window,
        client_depth: u8,
        width: u16,
        height: u16,
    ) -> Option<(Window, u8)> {
        let use_argb = client_depth == 32 && self.argb_visual.is_some() && self.argb_colormap.is_some();
        let (depth, visual, colormap) = if use_argb {
            (32, self.argb_visual.unwrap_or(self.root_visual), self.argb_colormap)
        } else {
            (self.root_depth, self.root_visual, None)
        };
        let container = self.conn.generate_id().ok()?;
        let mut aux = CreateWindowAux::new().background_pixel(0).border_pixel(0).override_redirect(1).event_mask(
            EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT | EventMask::STRUCTURE_NOTIFY,
        );
        if let Some(cmap) = colormap {
            aux = aux.colormap(cmap);
        }
        // Register container + client before mapping so X11Wm never places them onto the desktop.
        if let Ok(mut owned) = self.owned_windows.lock() {
            owned.insert(container);
            owned.insert(client_win);
        }
        if self
            .conn
            .create_window(depth, container, self.root, 0, 0, width, height, 0, WindowClass::INPUT_OUTPUT, visual, &aux)
            .ok()
            .and_then(|c| c.check().ok())
            .is_none()
        {
            if let Ok(mut owned) = self.owned_windows.lock() {
                owned.remove(&container);
                owned.remove(&client_win);
            }
            return None;
        }
        Some((container, depth))
    }

    fn dock_icon(&mut self, client_win: Window) {
        if self.icons.contains_key(&client_win) {
            return;
        }
        let Some(geo) = self.conn.get_geometry(client_win).ok().and_then(|c| c.reply().ok()) else {
            return;
        };
        let hints_size = read_normal_hints_size(&self.conn, client_win, self.atoms.wm_normal_hints);
        let scale = self.scale.load(Ordering::Acquire).clamp(1, 4);
        let (embed_w, embed_h) = embed_size_from_hints(geo.width, geo.height, hints_size, scale);
        let Some((container, depth)) = self.create_icon_container(client_win, geo.depth, embed_w, embed_h) else {
            return;
        };

        let _ = self.conn.composite_redirect_window(container, Redirect::MANUAL);
        // Keep the redirected container click-through at rest so it never steals pointer input from desktop X11 windows.
        let _ = self.conn.xfixes_set_window_shape_region(container, shape::SK::INPUT, 0, 0, self.empty_region);
        let _ = self.conn.change_save_set(SetMode::INSERT, client_win);
        let _ = self.conn.change_window_attributes(
            client_win,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
        );
        let _ = self.conn.reparent_window(client_win, container, 0, 0);
        let _ = self.conn.configure_window(
            client_win,
            &ConfigureWindowAux::new().x(0).y(0).width(u32::from(embed_w)).height(u32::from(embed_h)).border_width(0),
        );

        let embedded_msg = ClientMessageEvent::new(
            32,
            client_win,
            self.atoms.xembed,
            [CURRENT_TIME, XEMBED_EMBEDDED_NOTIFY, 0, container, XEMBED_VERSION],
        );
        let _ = self.conn.send_event(false, client_win, EventMask::NO_EVENT, embedded_msg);

        let wants_mapped = read_xembed_mapped(&self.conn, client_win, self.atoms.xembed_info).unwrap_or(true);
        let _ = self.conn.map_window(container);
        if wants_mapped {
            let _ = self.conn.map_window(client_win);
        }

        let Ok(damage_id) = self.conn.generate_id() else {
            let _ = self.conn.destroy_window(container);
            return;
        };
        let _ = self.conn.damage_create(damage_id, client_win, ReportLevel::NON_EMPTY);
        let _ = self.conn.clear_area(true, client_win, 0, 0, 0, 0);
        let _ = self.conn.flush();

        let (id, title) = read_icon_identity(&self.conn, client_win, &self.atoms);
        let pixmap = self.capture_icon_pixels(container, client_win, depth, embed_w, embed_h);

        self.containers.insert(container, client_win);
        self.damages.insert(damage_id, client_win);
        self.icons.insert(
            client_win,
            DockedIcon {
                container,
                damage: damage_id,
                depth,
                width: embed_w,
                height: embed_h,
                title: title.clone(),
                active: wants_mapped,
                last_pixmap: pixmap.clone(),
            },
        );
        let _ =
            self.dbus_tx.unbounded_send(DbusCommand::Add { win: client_win, id, title, active: wants_mapped, pixmap });
    }

    fn undock_icon(&mut self, client_win: Window, reparent_to_root: bool) {
        let Some(icon) = self.icons.remove(&client_win) else {
            return;
        };
        self.containers.remove(&icon.container);
        self.damages.remove(&icon.damage);
        let _ = self.conn.damage_destroy(icon.damage);
        if reparent_to_root {
            // Per XEmbed, return surviving client windows to the root before destroying our container
            // so SelectionClear / tray shutdown never destroys the application's icon window.
            let _ = self.conn.unmap_window(client_win);
            let _ = self.conn.reparent_window(client_win, self.root, 0, 0);
            let _ = self.conn.change_save_set(SetMode::DELETE, client_win);
        }
        let _ = self.conn.destroy_window(icon.container);
        let _ = self.conn.flush();
        if let Ok(mut owned) = self.owned_windows.lock() {
            owned.remove(&icon.container);
            owned.remove(&client_win);
        }
        let _ = self.dbus_tx.unbounded_send(DbusCommand::Remove { win: client_win });
    }

    fn handle_property_change(&mut self, client_win: Window, atom: Atom, dirty: &mut HashSet<Window>) {
        if atom == self.atoms.xembed_info {
            let mapped = read_xembed_mapped(&self.conn, client_win, self.atoms.xembed_info).unwrap_or(true);
            if mapped {
                let _ = self.conn.map_window(client_win);
                dirty.insert(client_win);
            } else {
                let _ = self.conn.unmap_window(client_win);
            }
            self.set_icon_active(client_win, mapped);
            return;
        }
        if atom == self.atoms.net_wm_name || atom == self.atoms.wm_name || atom == self.atoms.wm_class {
            let (_, title) = read_icon_identity(&self.conn, client_win, &self.atoms);
            if let Some(icon) = self.icons.get_mut(&client_win)
                && icon.title != title
            {
                icon.title.clone_from(&title);
                let active = icon.active;
                let _ = self.dbus_tx.unbounded_send(DbusCommand::UpdateMeta { win: client_win, title, active });
            }
        } else if atom == self.atoms.net_wm_icon {
            dirty.insert(client_win);
        }
    }

    fn set_icon_active(&mut self, client_win: Window, active: bool) {
        if let Some(icon) = self.icons.get_mut(&client_win)
            && icon.active != active
        {
            icon.active = active;
            let title = icon.title.clone();
            let _ = self.dbus_tx.unbounded_send(DbusCommand::UpdateMeta { win: client_win, title, active });
        }
    }

    fn refresh_icon_pixmap(&mut self, client_win: Window) {
        let Some((container, depth, width, height)) =
            self.icons.get(&client_win).map(|i| (i.container, i.depth, i.width, i.height))
        else {
            return;
        };
        let Some(pixmap) = self.capture_icon_pixels(container, client_win, depth, width, height) else {
            return;
        };
        if let Some(icon) = self.icons.get_mut(&client_win)
            && icon.last_pixmap.as_ref() != Some(&pixmap)
        {
            icon.last_pixmap = Some(pixmap.clone());
            let _ = self.dbus_tx.unbounded_send(DbusCommand::UpdateIcon { win: client_win, pixmap });
        }
    }

    fn capture_icon_pixels(
        &self,
        container: Window,
        client_win: Window,
        depth: u8,
        width: u16,
        height: u16,
    ) -> Option<SniPixmap> {
        let live = self.capture_container_pixmap(container, depth, width, height);
        if let Some(ref pixmap) = live
            && has_visible_pixel(&pixmap.2)
        {
            return live;
        }
        read_net_wm_icon(&self.conn, client_win, self.atoms.net_wm_icon).or(live)
    }

    fn capture_container_pixmap(&self, container: Window, depth: u8, width: u16, height: u16) -> Option<SniPixmap> {
        let pixmap_id = self.conn.generate_id().ok()?;
        self.conn.composite_name_window_pixmap(container, pixmap_id).ok()?.check().ok()?;
        let image = self.conn.get_image(ImageFormat::Z_PIXMAP, pixmap_id, 0, 0, width, height, !0).ok()?.reply().ok();
        let _ = self.conn.free_pixmap(pixmap_id);
        let reply = image?;
        let argb = x11_zpixmap_to_sni_argb32(&reply.data, depth, width, height)?;
        Some((i32::from(width), i32::from(height), argb))
    }

    fn deliver_click(&self, client_win: Window, button: u8, logical_x: i32, logical_y: i32) {
        let Some(icon) = self.icons.get(&client_win) else {
            return;
        };
        let scale = self.scale.load(Ordering::Acquire).clamp(1, 4);
        let (screen_w, screen_h) = self
            .conn
            .get_geometry(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or((self.screen_width, self.screen_height), |g| (g.width, g.height));
        let areas = self.work_areas.lock().map_or_default(|g| g.clone());
        let hit_rects = read_client_hit_rects(&self.conn, client_win);
        let (root_x, root_y, container_x, container_y) = scale_click_point(
            logical_x,
            logical_y,
            scale,
            icon.width,
            icon.height,
            screen_w,
            screen_h,
            &areas,
            &hit_rects,
        );
        // Place and temporarily make the redirected container input-hittable at the edge of the usable
        // work area so toolkits (GTK 3 XI2, Java AWT, Qt, Wine) receive real pointer/button events and
        // open popup menus flush outside the bar rather than behind it.
        let _ = self.conn.configure_window(
            icon.container,
            &ConfigureWindowAux::new().x(i32::from(container_x)).y(i32::from(container_y)).stack_mode(StackMode::ABOVE),
        );
        let _ = self.conn.xfixes_set_window_shape_region(icon.container, shape::SK::INPUT, 0, 0, NONE);
        let _ = self.conn.flush();

        let xtest_ok = self.has_xtest
            && self
                .conn
                .xtest_fake_input(MOTION_NOTIFY_EVENT, 0, CURRENT_TIME, self.root, root_x, root_y, 0)
                .ok()
                .and_then(|c| c.check().ok())
                .is_some()
            && self
                .conn
                .xtest_fake_input(BUTTON_PRESS_EVENT, button, CURRENT_TIME, self.root, root_x, root_y, 0)
                .ok()
                .and_then(|c| c.check().ok())
                .is_some()
            && self
                .conn
                .xtest_fake_input(BUTTON_RELEASE_EVENT, button, CURRENT_TIME, self.root, root_x, root_y, 0)
                .ok()
                .and_then(|c| c.check().ok())
                .is_some();

        if !xtest_ok {
            self.send_fallback_click(client_win, button, root_x, root_y, container_x, container_y);
        }

        // Restore click-through immediately after the click has been processed by the X server.
        let _ = self.conn.xfixes_set_window_shape_region(icon.container, shape::SK::INPUT, 0, 0, self.empty_region);
        let _ = self.conn.configure_window(icon.container, &ConfigureWindowAux::new().stack_mode(StackMode::BELOW));
        let _ = self.conn.flush();
    }

    fn send_fallback_click(
        &self,
        client_win: Window,
        button: u8,
        root_x: i16,
        root_y: i16,
        container_x: i16,
        container_y: i16,
    ) {
        let event_x = root_x.saturating_sub(container_x);
        let event_y = root_y.saturating_sub(container_y);
        let enter = EnterNotifyEvent {
            response_type: ENTER_NOTIFY_EVENT,
            detail: NotifyDetail::NONLINEAR,
            sequence: 0,
            time: CURRENT_TIME,
            root: self.root,
            event: client_win,
            child: NONE,
            root_x,
            root_y,
            event_x,
            event_y,
            state: KeyButMask::default(),
            mode: NotifyMode::NORMAL,
            same_screen_focus: 1,
        };
        let _ = self.conn.send_event(false, client_win, EventMask::NO_EVENT, enter);
        let press = ButtonPressEvent {
            response_type: BUTTON_PRESS_EVENT,
            detail: button,
            sequence: 0,
            time: CURRENT_TIME,
            root: self.root,
            event: client_win,
            child: NONE,
            root_x,
            root_y,
            event_x,
            event_y,
            state: KeyButMask::default(),
            same_screen: true,
        };
        let _ = self.conn.send_event(false, client_win, EventMask::NO_EVENT, press);
        let release = ButtonReleaseEvent {
            response_type: BUTTON_RELEASE_EVENT,
            detail: button,
            sequence: 0,
            time: CURRENT_TIME,
            root: self.root,
            event: client_win,
            child: NONE,
            root_x,
            root_y,
            event_x,
            event_y,
            state: button_mask_for(button),
            same_screen: true,
        };
        let _ = self.conn.send_event(false, client_win, EventMask::NO_EVENT, release);
    }

    fn deliver_scroll(&self, client_win: Window, delta: i32, vertical: bool) {
        if delta == 0 {
            return;
        }
        let button = match (vertical, delta > 0) {
            (true, true) => 4,   // wheel up
            (true, false) => 5,  // wheel down
            (false, true) => 6,  // wheel left
            (false, false) => 7, // wheel right
        };
        self.deliver_click(client_win, button, 0, 0);
    }

    fn cleanup(mut self) {
        let windows: Vec<Window> = self.icons.keys().copied().collect();
        for win in windows {
            self.undock_icon(win, true);
        }
        let _ = self.conn.destroy_window(self.selection_win);
        let _ = self.conn.xfixes_destroy_region(self.empty_region);
        if let Some(cmap) = self.argb_colormap {
            let _ = self.conn.free_colormap(cmap);
        }
        let _ = self.conn.flush();
        if let Ok(mut owned) = self.owned_windows.lock() {
            owned.clear();
        }
    }
}

fn button_mask_for(button: u8) -> KeyButMask {
    match button {
        1 => KeyButMask::BUTTON1,
        2 => KeyButMask::BUTTON2,
        3 => KeyButMask::BUTTON3,
        4 => KeyButMask::BUTTON4,
        5 => KeyButMask::BUTTON5,
        _ => KeyButMask::default(),
    }
}

fn find_argb32_visual(screen: &Screen) -> Option<Visualid> {
    for depth in &screen.allowed_depths {
        if depth.depth == 32 {
            for visual in &depth.visuals {
                if visual.class == VisualClass::TRUE_COLOR
                    && visual.red_mask == 0x00ff_0000
                    && visual.green_mask == 0x0000_ff00
                    && visual.blue_mask == 0x0000_00ff
                {
                    return Some(visual.visual_id);
                }
            }
            if let Some(visual) = depth.visuals.first() {
                return Some(visual.visual_id);
            }
        }
    }
    None
}

fn create_selection_owner(
    conn: &RustConnection,
    screen: &Screen,
    argb_visual: Option<Visualid>,
    argb_colormap: Option<Colormap>,
) -> Result<Window, Box<dyn Error>> {
    let win = conn.generate_id()?;
    let (depth, visual, colormap) = match (argb_visual, argb_colormap) {
        (Some(v), Some(c)) => (32, v, Some(c)),
        _ => (screen.root_depth, screen.root_visual, None),
    };
    let mut aux = CreateWindowAux::new()
        .background_pixel(0)
        .border_pixel(0)
        .override_redirect(1)
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE);
    if let Some(cmap) = colormap {
        aux = aux.colormap(cmap);
    }
    conn.create_window(depth, win, screen.root, -1, -1, 1, 1, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?.check()?;
    Ok(win)
}

fn set_selection_properties(
    conn: &RustConnection,
    selection_win: Window,
    atoms: &TrayAtoms,
    visual_id: Visualid,
) -> Result<(), Box<dyn Error>> {
    conn.change_property32(
        PropMode::REPLACE,
        selection_win,
        atoms.orientation,
        AtomEnum::CARDINAL,
        &[SYSTEM_TRAY_ORIENTATION_HORZ],
    )?
    .check()?;
    conn.change_property32(PropMode::REPLACE, selection_win, atoms.visual, AtomEnum::VISUALID, &[visual_id])?
        .check()?;
    conn.change_property32(
        PropMode::REPLACE,
        selection_win,
        atoms.icon_size,
        AtomEnum::CARDINAL,
        &[u32::from(BASE_EMBED_PX)],
    )?
    .check()?;
    Ok(())
}

fn read_xembed_mapped(conn: &RustConnection, win: Window, atom: Atom) -> Option<bool> {
    let reply = conn.get_property(false, win, atom, AtomEnum::ANY, 0, 2).ok()?.reply().ok()?;
    let mut vals = reply.value32()?;
    let _version = vals.next()?;
    let flags = vals.next()?;
    Some((flags & XEMBED_MAPPED) != 0)
}

fn read_normal_hints_size(conn: &RustConnection, win: Window, atom: Atom) -> Option<(u16, u16)> {
    const P_MIN_SIZE: u32 = 1 << 4;
    const P_BASE_SIZE: u32 = 1 << 8;
    // ICCCM WM_SIZE_HINTS layout: [flags, x, y, width, height, min_w, min_h, ...].
    let reply = conn.get_property(false, win, atom, AtomEnum::WM_SIZE_HINTS, 0, 18).ok()?.reply().ok()?;
    let vals: Vec<u32> = reply.value32()?.collect();
    let flags = *vals.first()?;
    if (flags & P_MIN_SIZE) != 0
        && let (Some(&w), Some(&h)) = (vals.get(5), vals.get(6))
        && w > 0
        && h > 0
    {
        return Some((u16::try_from(w).unwrap_or(MAX_EMBED_PX), u16::try_from(h).unwrap_or(MAX_EMBED_PX)));
    }
    if (flags & P_BASE_SIZE) != 0
        && let (Some(&w), Some(&h)) = (vals.get(15), vals.get(16))
        && w > 0
        && h > 0
    {
        return Some((u16::try_from(w).unwrap_or(MAX_EMBED_PX), u16::try_from(h).unwrap_or(MAX_EMBED_PX)));
    }
    None
}

fn read_string_prop(conn: &RustConnection, win: Window, atom: Atom, prop_type: Atom) -> Option<String> {
    let reply = conn.get_property(false, win, atom, prop_type, 0, 256).ok()?.reply().ok()?;
    if reply.value.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&reply.value).trim_matches('\0').trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn read_wm_class(conn: &RustConnection, win: Window, atom: Atom) -> (Option<String>, Option<String>) {
    let Some(reply) = conn.get_property(false, win, atom, AtomEnum::STRING, 0, 256).ok().and_then(|c| c.reply().ok())
    else {
        return (None, None);
    };
    let mut parts =
        reply.value.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).trim().to_owned());
    let instance = parts.next();
    let class = parts.next();
    (instance, class)
}

fn is_internal_wrapper_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("explorer.exe")
        || name.eq_ignore_ascii_case("wine")
        || name.eq_ignore_ascii_case("JavaEmbeddedFrame")
}

fn build_icon_identity(
    win: Window,
    net_name: Option<String>,
    wm_name: Option<String>,
    instance: Option<String>,
    class: Option<String>,
) -> (String, String) {
    let clean = |v: Option<String>| v.filter(|s| !s.is_empty() && !is_internal_wrapper_name(s));
    let clean_class = clean(class);
    let clean_instance = clean(instance);
    let raw_class = clean_class.as_deref().or(clean_instance.as_deref()).unwrap_or("").to_owned();
    let title = clean(net_name)
        .or_else(|| clean(wm_name))
        .or(clean_class)
        .or(clean_instance)
        .unwrap_or_else(|| "Background app".to_owned());
    let slug_src = if !raw_class.is_empty() {
        raw_class.as_str()
    } else if title != "Background app" {
        title.as_str()
    } else {
        ""
    };
    let id = if slug_src.is_empty() {
        format!("tray-{win}")
    } else {
        let slug: String =
            slug_src.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
        format!("tray-{slug}")
    };
    (id, title)
}

fn read_icon_identity(conn: &RustConnection, win: Window, atoms: &TrayAtoms) -> (String, String) {
    let net_name = read_string_prop(conn, win, atoms.net_wm_name, atoms.utf8_string);
    let wm_name = read_string_prop(conn, win, atoms.wm_name, AtomEnum::ANY.into());
    let (instance, class) = read_wm_class(conn, win, atoms.wm_class);
    build_icon_identity(win, net_name, wm_name, instance, class)
}

fn read_net_wm_icon(conn: &RustConnection, win: Window, atom: Atom) -> Option<SniPixmap> {
    let reply = conn.get_property(false, win, atom, AtomEnum::CARDINAL, 0, 65_536).ok()?.reply().ok()?;
    let words: Vec<u32> = reply.value32()?.collect();
    decode_net_wm_icon(&words)
}

/// Choose the container embed dimensions for a docked X11 icon window.
#[must_use]
fn embed_size_from_hints(geo_w: u16, geo_h: u16, hints: Option<(u16, u16)>, scale: u32) -> (u16, u16) {
    let default_px = u16::try_from(u32::from(BASE_EMBED_PX).saturating_mul(scale.clamp(1, 4)))
        .unwrap_or(MAX_EMBED_PX)
        .min(MAX_EMBED_PX);
    if let Some((hw, hh)) = hints
        && hw >= MIN_EMBED_PX
        && hh >= MIN_EMBED_PX
    {
        return (hw.clamp(MIN_EMBED_PX, MAX_EMBED_PX), hh.clamp(MIN_EMBED_PX, MAX_EMBED_PX));
    }
    if geo_w >= MIN_EMBED_PX && geo_h >= MIN_EMBED_PX && geo_w <= MAX_EMBED_PX && geo_h <= MAX_EMBED_PX {
        return (geo_w, geo_h);
    }
    (default_px, default_px)
}

fn clamp_icon_size(req_w: u16, req_h: u16, cur_w: u16, cur_h: u16) -> (u16, u16) {
    let w = if req_w >= MIN_EMBED_PX { req_w.min(MAX_EMBED_PX) } else { cur_w };
    let h = if req_h >= MIN_EMBED_PX { req_h.min(MAX_EMBED_PX) } else { cur_h };
    (w, h)
}

/// Convert a little-endian X11 `ZPixmap` (`depth` 32 premultiplied BGRA or `depth` 24 opaque BGRX)
/// into straight ARGB32 network byte order (`[A, R, G, B]` per pixel) expected by `StatusNotifierItem`.
#[must_use]
fn x11_zpixmap_to_sni_argb32(raw: &[u8], depth: u8, width: u16, height: u16) -> Option<Vec<u8>> {
    let pixels = usize::from(width).checked_mul(usize::from(height))?;
    let expected = pixels.checked_mul(4)?;
    if raw.len() < expected || pixels == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(expected);
    for &[blue, green, red, alpha] in raw[..expected].as_chunks::<4>().0 {
        if depth == 32 {
            if alpha == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else if alpha == 255 {
                out.extend_from_slice(&[255, red, green, blue]);
            } else {
                let a16 = u16::from(alpha);
                let unpre = |chan: u8| -> u8 {
                    let scaled = (u16::from(chan) * 255 + a16 / 2) / a16;
                    u8::try_from(scaled.min(255)).unwrap_or(255)
                };
                out.extend_from_slice(&[alpha, unpre(red), unpre(green), unpre(blue)]);
            }
        } else {
            out.extend_from_slice(&[255, red, green, blue]);
        }
    }
    Some(out)
}

fn has_visible_pixel(argb: &[u8]) -> bool {
    argb.as_chunks::<4>().0.iter().any(|px| px[0] > 0)
}

/// Decode the best icon from a `_NET_WM_ICON` `CARDINAL` property array (`[w, h, argb0, ...]`).
#[must_use]
fn decode_net_wm_icon(words: &[u32]) -> Option<SniPixmap> {
    let mut pos = 0_usize;
    let mut best: Option<(u32, u32, &[u32])> = None;
    while pos + 2 <= words.len() {
        let w = words[pos];
        let h = words[pos + 1];
        pos += 2;
        if w == 0 || h == 0 || w > MAX_WM_ICON_SIDE || h > MAX_WM_ICON_SIDE {
            break;
        }
        let count = usize::try_from(w).ok()?.checked_mul(usize::try_from(h).ok()?)?;
        let end = pos.checked_add(count)?;
        if end > words.len() {
            break;
        }
        let slice = &words[pos..end];
        pos = end;
        let pick = match best {
            None => true,
            Some((bw, bh, _)) => {
                let target = u32::from(BASE_EMBED_PX);
                let cur_good = w.min(h) >= target;
                let best_good = bw.min(bh) >= target;
                match (cur_good, best_good) {
                    (true, false) => true,
                    (true, true) => w * h < bw * bh,
                    (false, false) => w * h > bw * bh,
                    (false, true) => false,
                }
            }
        };
        if pick {
            best = Some((w, h, slice));
        }
    }
    let (w, h, slice) = best?;
    let mut bytes = Vec::with_capacity(slice.len() * 4);
    for &argb in slice {
        bytes.extend_from_slice(&argb.to_be_bytes());
    }
    Some((i32::try_from(w).ok()?, i32::try_from(h).ok()?, bytes))
}

fn intersect_rect_lists(a: &[Rectangle], b: &[Rectangle]) -> Vec<Rectangle> {
    let mut out = Vec::new();
    for ra in a {
        let ax0 = i32::from(ra.x);
        let ay0 = i32::from(ra.y);
        let ax1 = ax0 + i32::from(ra.width);
        let ay1 = ay0 + i32::from(ra.height);
        for rb in b {
            let x0 = ax0.max(i32::from(rb.x));
            let y0 = ay0.max(i32::from(rb.y));
            let x1 = ax1.min(i32::from(rb.x) + i32::from(rb.width));
            let y1 = ay1.min(i32::from(rb.y) + i32::from(rb.height));
            if x1 > x0 && y1 > y0 {
                out.push(Rectangle {
                    x: i16::try_from(x0).unwrap_or(0),
                    y: i16::try_from(y0).unwrap_or(0),
                    width: u16::try_from(x1 - x0).unwrap_or(0),
                    height: u16::try_from(y1 - y0).unwrap_or(0),
                });
            }
        }
    }
    out
}

/// Read the effective X11 hit-test rectangles of `client_win` (`ShapeBounding` intersected with
/// `ShapeInput` per the X11 Shape extension).
fn read_client_hit_rects(conn: &RustConnection, client_win: Window) -> Vec<Rectangle> {
    let bounding = conn
        .shape_get_rectangles(client_win, shape::SK::BOUNDING)
        .ok()
        .and_then(|c| c.reply().ok())
        .map_or_default(|r| r.rectangles);
    let input = conn
        .shape_get_rectangles(client_win, shape::SK::INPUT)
        .ok()
        .and_then(|c| c.reply().ok())
        .map_or_default(|r| r.rectangles);
    match (bounding.is_empty(), input.is_empty()) {
        (false, false) => intersect_rect_lists(&bounding, &input),
        (false, true) => bounding,
        (true, false) => input,
        (true, true) => Vec::new(),
    }
}

/// Pick a guaranteed hit-testable client-local point `(hit_x, hit_y)` inside `client_win`'s `XShape`
/// rectangles (clamped to `[0, icon_w) x [0, icon_h)`).
///
/// Wine shapes each X11 tray icon window to its drawn non-transparent pixels (`ShapeBounding`),
/// so an icon with transparent margins or a hollow middle (such as a ring, triangle, or letter) can
/// have no hit-testable pixel on the container's outer row or center column.
#[must_use]
fn pick_hit_point(icon_w: u16, icon_h: u16, from_above: bool, from_below: bool, hit_rects: &[Rectangle]) -> (i32, i32) {
    let max_x = i32::from(icon_w).saturating_sub(1).max(0);
    let max_y = i32::from(icon_h).saturating_sub(1).max(0);
    let fallback = (
        i32::from(icon_w) / 2,
        if from_above {
            max_y
        } else if from_below {
            0
        } else {
            i32::from(icon_h) / 2
        },
    );
    let mut best: Option<(i32, i32, i32)> = None;
    let center_x = i32::from(icon_w) / 2;
    let center_y = i32::from(icon_h) / 2;
    for rect in hit_rects {
        let x0 = i32::from(rect.x).max(0);
        let y0 = i32::from(rect.y).max(0);
        let x1 = (i32::from(rect.x) + i32::from(rect.width) - 1).min(max_x);
        let y1 = (i32::from(rect.y) + i32::from(rect.height) - 1).min(max_y);
        if x1 < x0 || y1 < y0 {
            continue;
        }
        let hx = i32::midpoint(x0, x1);
        let (hy, score) = if from_above {
            (y1, y1 * 1024 - (hx - center_x).abs())
        } else if from_below {
            (y0, (max_y - y0) * 1024 - (hx - center_x).abs())
        } else {
            let cy = center_y.clamp(y0, y1);
            let cx = center_x.clamp(x0, x1);
            let cand_score = -((cx - center_x).abs() + (cy - center_y).abs());
            if best.is_none_or(|(s, _, _)| cand_score > s) {
                best = Some((cand_score, cx, cy));
            }
            continue;
        };
        if best.is_none_or(|(s, _, _)| score > s) {
            best = Some((score, hx, hy));
        }
    }
    best.map_or(fallback, |(_, hx, hy)| (hx, hy))
}

fn pick_work_area(logical_x: i32, logical_y: i32, work_areas: &[OutputWorkArea]) -> Option<OutputWorkArea> {
    work_areas
        .iter()
        .copied()
        .find(|a| {
            let (ox, oy, ow, oh) = a.output;
            ow > 0
                && oh > 0
                && logical_x >= ox
                && logical_x < ox.saturating_add(ow)
                && logical_y >= oy
                && logical_y < oy.saturating_add(oh)
        })
        .or_else(|| work_areas.first().copied())
}

/// Convert logical bar click coordinates `(logical_x, logical_y)` into X11 root coordinates and
/// clamped container placement `(root_x, root_y, container_x, container_y)`.
///
/// When `work_areas` excludes a top or bottom bar, the pointer target is clamped to the first pixel
/// row inside the usable work area and the hidden icon container is aligned so a guaranteed
/// `XShape`-hittable pixel of the client window sits directly under `(root_x, root_y)`: pointer-anchored
/// menus (Java AWT, Wine) start flush against the bar and icon-bottom-anchored menus (GTK 3) start
/// cleanly below it, even for shaped icons with transparent margins or hollow centers.
#[must_use]
#[allow(clippy::too_many_arguments)] // pure geometry helper tested directly in unit tests
fn scale_click_point(
    logical_x: i32,
    logical_y: i32,
    scale: u32,
    icon_w: u16,
    icon_h: u16,
    screen_w: u16,
    screen_h: u16,
    work_areas: &[OutputWorkArea],
    hit_rects: &[Rectangle],
) -> (i16, i16, i16, i16) {
    let scale_i = i32::try_from(scale.clamp(1, 4)).unwrap_or(1);
    let root_max_x = i32::from(screen_w).saturating_sub(1).max(0);
    let root_max_y = i32::from(screen_h).saturating_sub(1).max(0);
    let box_max_x = i32::from(screen_w.saturating_sub(icon_w));
    let box_max_y = i32::from(screen_h.saturating_sub(icon_h));
    let scaled_x = logical_x.saturating_mul(scale_i);
    let scaled_y = logical_y.saturating_mul(scale_i);

    let (target_x, target_y, from_above, from_below) = if let Some(area) =
        pick_work_area(logical_x, logical_y, work_areas)
        && area.usable.2 > 0
        && area.usable.3 > 0
    {
        let (ux, uy, uw, uh) = area.usable;
        let min_x = ux.saturating_mul(scale_i);
        let max_x = ux.saturating_add(uw).saturating_mul(scale_i).saturating_sub(1).max(min_x);
        let min_y = uy.saturating_mul(scale_i);
        let max_y = uy.saturating_add(uh).saturating_mul(scale_i).saturating_sub(1).max(min_y);
        let rx = scaled_x.clamp(min_x, max_x).clamp(0, root_max_x);
        let ry = scaled_y.clamp(min_y, max_y).clamp(0, root_max_y);
        (rx, ry, scaled_y < min_y, scaled_y > max_y)
    } else {
        (scaled_x.clamp(0, root_max_x), scaled_y.clamp(0, root_max_y), false, false)
    };

    let (hit_x, hit_y) = pick_hit_point(icon_w, icon_h, from_above, from_below, hit_rects);
    let cx = (target_x - hit_x).clamp(0, box_max_x);
    let cy = (target_y - hit_y).clamp(0, box_max_y);
    let rx = (cx + hit_x).clamp(0, root_max_x);
    let ry = (cy + hit_y).clamp(0, root_max_y);
    (
        i16::try_from(rx).unwrap_or(0),
        i16::try_from(ry).unwrap_or(0),
        i16::try_from(cx).unwrap_or(0),
        i16::try_from(cy).unwrap_or(0),
    )
}

// D-Bus StatusNotifierItem publisher -------------------------------------------------------------------------------

static NEXT_ITEM_SEQ: AtomicU64 = AtomicU64::new(1);

struct SniState {
    id: String,
    title: String,
    status: String,
    pixmap: Option<SniPixmap>,
}

struct PublishedItem {
    bus_name: String,
    conn: Connection,
    state: Arc<Mutex<SniState>>,
}

mod sni_interface {
    #![allow(missing_docs, clippy::unused_self, clippy::used_underscore_binding)]

    use std::sync::{Arc, Mutex};

    use x11rb::protocol::xproto::Window;
    use zbus::object_server::SignalEmitter;
    use zbus::{ObjectPath, OwnedObjectPath};

    use super::{SniPixmap, SniState, X11Command, X11Wake};

    pub struct XEmbedSniItem {
        pub win: Window,
        pub state: Arc<Mutex<SniState>>,
        pub wake: X11Wake,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl XEmbedSniItem {
        #[zbus(property)]
        fn category(&self) -> &'static str {
            "ApplicationStatus"
        }

        #[zbus(property)]
        fn id(&self) -> String {
            self.state.lock().map_or_else(|_| String::new(), |s| s.id.clone())
        }

        #[zbus(property)]
        fn title(&self) -> String {
            self.state.lock().map_or_else(|_| String::new(), |s| s.title.clone())
        }

        #[zbus(property)]
        fn status(&self) -> String {
            self.state.lock().map_or_else(|_| "Active".to_owned(), |s| s.status.clone())
        }

        #[zbus(property)]
        fn window_id(&self) -> i32 {
            i32::from_ne_bytes(self.win.to_ne_bytes())
        }

        #[zbus(property)]
        fn icon_name(&self) -> &'static str {
            ""
        }

        #[zbus(property)]
        fn icon_theme_path(&self) -> &'static str {
            ""
        }

        #[zbus(property)]
        fn icon_pixmap(&self) -> Vec<SniPixmap> {
            self.state.lock().ok().and_then(|s| s.pixmap.clone()).into_iter().collect()
        }

        #[zbus(property)]
        fn overlay_icon_name(&self) -> &'static str {
            ""
        }

        #[zbus(property)]
        fn overlay_icon_pixmap(&self) -> Vec<SniPixmap> {
            Vec::new()
        }

        #[zbus(property)]
        fn attention_icon_name(&self) -> &'static str {
            ""
        }

        #[zbus(property)]
        fn attention_icon_pixmap(&self) -> Vec<SniPixmap> {
            Vec::new()
        }

        #[zbus(property)]
        fn attention_movie_name(&self) -> &'static str {
            ""
        }

        #[zbus(property)]
        fn tool_tip(&self) -> (String, Vec<SniPixmap>, String, String) {
            let title = self.state.lock().map_or_else(|_| String::new(), |s| s.title.clone());
            (String::new(), Vec::new(), title, String::new())
        }

        #[zbus(property)]
        fn item_is_menu(&self) -> bool {
            false
        }

        #[zbus(property)]
        fn menu(&self) -> OwnedObjectPath {
            ObjectPath::from_static_str_unchecked("/NO_DBUSMENU").into()
        }

        fn activate(&self, x: i32, y: i32) {
            self.wake.send(X11Command::Click { win: self.win, button: 1, x, y });
        }

        fn secondary_activate(&self, x: i32, y: i32) {
            self.wake.send(X11Command::Click { win: self.win, button: 2, x, y });
        }

        fn context_menu(&self, x: i32, y: i32) {
            self.wake.send(X11Command::Click { win: self.win, button: 3, x, y });
        }

        fn scroll(&self, delta: i32, orientation: &str) {
            let vertical = !orientation.eq_ignore_ascii_case("horizontal");
            self.wake.send(X11Command::Scroll { win: self.win, delta, vertical });
        }

        #[zbus(signal)]
        pub async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal)]
        pub async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal)]
        pub async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal)]
        pub async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
    }
}

/// Connect to the session bus directly over Unix domain socket when local so zbus never spawns
/// a background `blocking` thread that wakes every 500 ms (`neodesk_services::dbus::connect`).
fn session_builder() -> zbus::Result<zbus::connection::Builder<'static>> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixStream};
    use zbus::address::transport::{Transport, UnixSocket};

    let address = zbus::Address::session()?;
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
    match stream {
        Some(stream) => {
            let stream = stream.map_err(|err| zbus::Error::InputOutput(Arc::new(err)))?;
            Ok(zbus::connection::Builder::unix_stream(stream))
        }
        None => Ok(zbus::connection::Builder::address(address)),
    }
}

async fn register_with_watcher(conn: &Connection, bus_name: &str) {
    let _ = conn
        .call_method(Some(WATCHER_NAME), WATCHER_PATH, Some(WATCHER_IFACE), "RegisterStatusNotifierItem", &(bus_name,))
        .await;
}

async fn publish_item(
    win: Window,
    id: String,
    title: String,
    active: bool,
    pixmap: Option<SniPixmap>,
    wake: X11Wake,
) -> Option<PublishedItem> {
    let seq = NEXT_ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
    let bus_name = format!("org.kde.StatusNotifierItem-{}-{seq}", std::process::id());
    let state = Arc::new(Mutex::new(SniState {
        id,
        title,
        status: if active { "Active".to_owned() } else { "Passive".to_owned() },
        pixmap,
    }));
    let iface = sni_interface::XEmbedSniItem { win, state: Arc::clone(&state), wake };
    let builder = session_builder().ok()?;
    let conn = builder.serve_at(ITEM_PATH, iface).name(bus_name.as_str()).build().await.ok()?;
    register_with_watcher(&conn, &bus_name).await;
    Some(PublishedItem { bus_name, conn, state })
}

fn run_dbus_loop(mut rx: mpsc::UnboundedReceiver<DbusCommand>, wake: X11Wake) {
    zbus::block_on(async move {
        let Ok(builder) = session_builder() else {
            // No session D-Bus (e.g. minimal headless test): still drain commands until X11 exits.
            while rx.next().await.is_some() {}
            return;
        };
        let Ok(monitor) = builder.build().await else {
            while rx.next().await.is_some() {}
            return;
        };
        let watcher_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus")
            .member("NameOwnerChanged")
            .path("/org/freedesktop/DBus")
            .arg(0, WATCHER_NAME)
            .build();
        let mut signals = match watcher_rule {
            Ok(rule) => MessageStream::for_match_rule(rule, &monitor, std::num::NonZeroUsize::new(16)).await.ok(),
            Err(_) => None,
        };

        let mut items: HashMap<Window, PublishedItem> = HashMap::new();
        loop {
            let next_cmd = rx.next();
            let cmd_or_sig = if let Some(sig_stream) = signals.as_mut() {
                match select(next_cmd, sig_stream.next()).await {
                    Either::Left((cmd, _)) => Either::Left(cmd),
                    Either::Right((sig, _)) => Either::Right(sig),
                }
            } else {
                Either::Left(next_cmd.await)
            };

            match cmd_or_sig {
                Either::Left(None) => break,
                Either::Left(Some(cmd)) => handle_dbus_cmd(&mut items, cmd, &wake).await,
                Either::Right(Some(Ok(msg))) => {
                    if let Ok((name, _old_owner, new_owner)) = msg.body().deserialize::<(String, String, String)>()
                        && name == WATCHER_NAME
                        && !new_owner.is_empty()
                    {
                        for item in items.values() {
                            register_with_watcher(&item.conn, &item.bus_name).await;
                        }
                    }
                }
                Either::Right(Some(Err(_)) | None) => {
                    signals = None;
                }
            }
        }
    });
}

async fn handle_dbus_cmd(items: &mut HashMap<Window, PublishedItem>, cmd: DbusCommand, wake: &X11Wake) {
    match cmd {
        DbusCommand::Add { win, id, title, active, pixmap } => {
            if let Some(published) = publish_item(win, id, title, active, pixmap, wake.clone()).await {
                items.insert(win, published);
            }
        }
        DbusCommand::UpdateIcon { win, pixmap } => {
            if let Some(item) = items.get(&win) {
                if let Ok(mut guard) = item.state.lock() {
                    guard.pixmap = Some(pixmap);
                }
                if let Ok(iface) =
                    item.conn.object_server().interface::<_, sni_interface::XEmbedSniItem>(ITEM_PATH).await
                {
                    let _ = sni_interface::XEmbedSniItem::new_icon(iface.signal_emitter()).await;
                }
            }
        }
        DbusCommand::UpdateMeta { win, title, active } => {
            if let Some(item) = items.get(&win) {
                let status = if active { "Active" } else { "Passive" };
                let (title_changed, status_changed) = item.state.lock().map_or((false, false), |mut guard| {
                    let tc = guard.title != title;
                    let sc = guard.status != status;
                    guard.title = title;
                    status.clone_into(&mut guard.status);
                    (tc, sc)
                });
                if let Ok(iface) =
                    item.conn.object_server().interface::<_, sni_interface::XEmbedSniItem>(ITEM_PATH).await
                {
                    let emitter = iface.signal_emitter();
                    if title_changed {
                        let _ = sni_interface::XEmbedSniItem::new_title(emitter).await;
                        let _ = sni_interface::XEmbedSniItem::new_tool_tip(emitter).await;
                    }
                    if status_changed {
                        let _ = sni_interface::XEmbedSniItem::new_status(emitter, status).await;
                    }
                }
            }
        }
        DbusCommand::Remove { win } => {
            // Dropping the dedicated Connection releases its org.kde.StatusNotifierItem-<pid>-<seq>
            // bus name immediately, notifying StatusNotifierWatcher to remove the icon.
            items.remove(&win);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_32bit_premultiplied_bgra_and_24bit_bgrx_to_sni_argb32() {
        let raw_32 = [
            0_u8, 0, 0, 0, // fully transparent
            0x33, 0x22, 0x11, 0xff, // opaque B=0x33 G=0x22 R=0x11
            64, 32, 128, 128, // 50% alpha premultiplied (B=64, G=32, R=128, A=128) -> (R=255, G=64, B=128)
        ];
        let out_32 = x11_zpixmap_to_sni_argb32(&raw_32, 32, 3, 1).unwrap();
        assert_eq!(out_32, vec![0, 0, 0, 0, 0xff, 0x11, 0x22, 0x33, 128, 255, 64, 128]);

        let raw_24 = [0xaa_u8, 0xbb, 0xcc, 0x00];
        let out_24 = x11_zpixmap_to_sni_argb32(&raw_24, 24, 1, 1).unwrap();
        assert_eq!(out_24, vec![0xff, 0xcc, 0xbb, 0xaa]);

        assert!(x11_zpixmap_to_sni_argb32(&[0; 3], 32, 1, 1).is_none());
    }

    #[test]
    fn decodes_best_size_from_net_wm_icon_and_rejects_malformed_entries() {
        let mut words = Vec::new();
        // 16x16 icon
        words.push(16);
        words.push(16);
        words.extend(std::iter::repeat_n(0xff11_2233_u32, 16 * 16));
        // 32x32 icon (smallest >= 24px -> preferred)
        words.push(32);
        words.push(32);
        words.extend(std::iter::repeat_n(0x8044_5566_u32, 32 * 32));
        // 64x64 icon (larger than 32x32 -> skipped)
        words.push(64);
        words.push(64);
        words.extend(std::iter::repeat_n(0xff77_8899_u32, 64 * 64));

        let (w, h, bytes) = decode_net_wm_icon(&words).unwrap();
        assert_eq!((w, h), (32, 32));
        assert_eq!(&bytes[..4], &[0x80, 0x44, 0x55, 0x66]);

        // Truncated or oversized entries return None instead of panicking.
        assert!(decode_net_wm_icon(&[32, 32, 0xff]).is_none());
        assert!(decode_net_wm_icon(&[9999, 9999, 0]).is_none());
    }

    #[test]
    fn embed_size_and_click_scaling_respect_hints_and_hidpi_scale() {
        assert_eq!(embed_size_from_hints(1, 1, None, 1), (24, 24));
        assert_eq!(embed_size_from_hints(1, 1, None, 2), (48, 48));
        assert_eq!(embed_size_from_hints(20, 20, None, 1), (20, 20));
        assert_eq!(embed_size_from_hints(1, 1, Some((22, 22)), 1), (22, 22));
        assert_eq!(embed_size_from_hints(200, 200, None, 1), (24, 24));

        assert_eq!(scale_click_point(500, 14, 1, 24, 24, 1280, 800, &[], &[]), (500, 14, 488, 2));
        assert_eq!(scale_click_point(500, 14, 2, 48, 48, 2560, 1600, &[], &[]), (1000, 28, 976, 4));
        assert_eq!(scale_click_point(0, 0, 1, 24, 24, 1280, 800, &[], &[]), (12, 12, 0, 0));

        // Top bar (32 px): click inside bar clamps to first usable row (y=32) and anchors container bottom there.
        let top_bar = [OutputWorkArea { output: (0, 0, 1920, 1080), usable: (0, 32, 1920, 1048) }];
        assert_eq!(scale_click_point(1600, 14, 1, 24, 24, 1920, 1080, &top_bar, &[]), (1600, 32, 1588, 9));
        // Top bar at 2x HiDPI: logical y=32 -> physical y=64, 48x48 container bottom row is 64 (y=17..65).
        assert_eq!(scale_click_point(1600, 14, 2, 48, 48, 3840, 2160, &top_bar, &[]), (3200, 64, 3176, 17));

        // Shaped Wine icon (20x20 window with 16x16 drawn shape at y=2..18): aligns lowest drawn row (y=17) with root_y=32.
        let wine_shape = [Rectangle { x: 2, y: 2, width: 16, height: 16 }];
        assert_eq!(scale_click_point(1600, 14, 1, 20, 20, 1920, 1080, &top_bar, &wine_shape), (1600, 32, 1591, 15));

        // Hollow 'n'-shaped icon (two separate feet on lowest row y=16 with a gap at the middle column x=10):
        // click aligns one of the feet directly under (1600, 32), never missing into the center hole.
        let hollow_shape =
            [Rectangle { x: 3, y: 14, width: 3, height: 3 }, Rectangle { x: 14, y: 14, width: 3, height: 3 }];
        let (rx, ry, cx, cy) = scale_click_point(1600, 14, 1, 20, 20, 1920, 1080, &top_bar, &hollow_shape);
        assert_eq!((rx, ry), (1600, 32));
        let (lx, ly) = (rx - cx, ry - cy);
        assert!(
            hollow_shape.iter().any(|r| {
                lx >= r.x
                    && lx < r.x + i16::try_from(r.width).unwrap()
                    && ly >= r.y
                    && ly < r.y + i16::try_from(r.height).unwrap()
            }),
            "click local point ({lx}, {ly}) missed hollow icon shape"
        );

        // Bottom bar (32 px): click inside bottom bar clamps to last usable row (y=1047) and anchors container top there.
        let bottom_bar = [OutputWorkArea { output: (0, 0, 1920, 1080), usable: (0, 0, 1920, 1048) }];
        assert_eq!(scale_click_point(1600, 1064, 1, 24, 24, 1920, 1080, &bottom_bar, &[]), (1600, 1047, 1588, 1047));
        assert_eq!(
            scale_click_point(1600, 1064, 1, 20, 20, 1920, 1080, &bottom_bar, &wine_shape),
            (1600, 1047, 1591, 1045)
        );
    }

    #[test]
    fn icon_identity_is_stable_across_restarts_and_never_exposes_internal_host_names() {
        let (id1, title1) = build_icon_identity(
            100,
            Some("Dropbox - Up to date".to_owned()),
            None,
            Some("dropbox".to_owned()),
            Some("Dropbox".to_owned()),
        );
        let (id2, title2) = build_icon_identity(
            200,
            Some("Dropbox - Syncing".to_owned()),
            None,
            Some("dropbox".to_owned()),
            Some("Dropbox".to_owned()),
        );
        assert_eq!(id1, "tray-Dropbox");
        assert_eq!(id1, id2);
        assert_eq!(title1, "Dropbox - Up to date");
        assert_eq!(title2, "Dropbox - Syncing");

        let (host_id, host_title) =
            build_icon_identity(300, None, None, Some("explorer.exe".to_owned()), Some("explorer.exe".to_owned()));
        assert_eq!(host_title, "Background app");
        assert!(!host_id.to_ascii_lowercase().contains("wine"));
        assert!(!host_id.to_ascii_lowercase().contains("explorer"));

        let (java_id, java_title) = build_icon_identity(
            400,
            Some("JavaEmbeddedFrame".to_owned()),
            Some("JavaEmbeddedFrame".to_owned()),
            Some("JavaTray".to_owned()),
            Some("JavaTray".to_owned()),
        );
        assert_eq!(java_id, "tray-JavaTray");
        assert_eq!(java_title, "JavaTray");
    }
}
