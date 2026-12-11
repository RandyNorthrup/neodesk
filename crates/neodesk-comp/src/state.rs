// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Core compositor state, window/workspace management, native shortcuts, and atomic session locking.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Instant;

use neodesk_core::compositor::MINIMISED_WORKSPACE;
use neodesk_core::compositor::neodesk::{Event, Reply, Request, WireMode, WireMonitor, WireWindow, WireWorkspace};
use neodesk_core::paths;
use neodesk_core::shortcuts::{Action, Direction, Modifiers, ShortcutSet};
use smithay::desktop::{PopupManager, Space, Window, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::{LoopHandle, LoopSignal};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER, Size, Transform};
use smithay::wayland::alpha_modifier::AlphaModifierState;
use smithay::wayland::compositor::{CompositorClientState, CompositorState, with_states};
use smithay::wayland::content_type::ContentTypeState;
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState};
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::ext_data_control::DataControlState as ExtDataControlState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::wlr_data_control::DataControlState as WlrDataControlState;
use smithay::wayland::session_lock::{LockSurface, SessionLockManagerState};
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::{XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::X11Wm;

use crate::effects::EffectsState;
use crate::protocols::ProtocolState;

/// Compositor protocol revision returned by `Ping`.
pub const PROTOCOL_VERSION: u32 = 1;
/// Compositor name advertised in IPC replies.
pub const COMPOSITOR_NAME: &str = "neodesk-comp";
/// Default initial workspace name.
pub const DEFAULT_WORKSPACE: &str = "1";
/// Inner gap between tiled windows in logical pixels.
pub const TILE_GAP_PX: i32 = 8;

/// Per-client Wayland state attached when a client connects to the compositor socket.
#[derive(Default)]
pub struct ClientState {
    /// Smithay compositor surface tracking state.
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

/// Metadata tracked alongside each mapped XDG toplevel window.
#[derive(Debug, Clone)]
pub struct ManagedWindow {
    /// Numeric monotonic window identifier.
    pub id: u64,
    /// Hex handle (`"0x1"`, `"0x2"`, ...) matching `neodesk_core::compositor::Window::address`.
    pub address: String,
    /// Stable identifier for foreign-toplevel / capture references.
    pub stable_id: String,
    /// Smithay desktop window handle.
    pub window: Window,
    /// Assigned workspace name (`"1"`..`"9"` or named).
    pub workspace: String,
    /// Real native minimised state (no hidden workspace hack needed internally).
    pub minimised: bool,
    /// Fullscreen state.
    pub fullscreen: bool,
    /// Floating state.
    pub floating: bool,
    /// Monotonic focus counter (higher = more recently focused).
    pub focus_rank: u64,
    /// First non-empty app ID observed when the window mapped.
    pub initial_class: String,
    /// `ext-foreign-toplevel-list-v1` handle broadcast to bars/docks/switchers.
    pub foreign_handle: Option<ForeignToplevelHandle>,
}

impl ManagedWindow {
    /// Current app ID (`xdg_toplevel.app_id` or X11 `WM_CLASS`).
    #[must_use]
    pub fn app_id(&self) -> String {
        if let Some(x11) = self.window.x11_surface() {
            return x11.class();
        }
        let Some(toplevel) = self.window.toplevel() else {
            return String::new();
        };
        with_states(toplevel.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok())
                .and_then(|d| d.app_id.clone())
                .unwrap_or_default()
        })
    }

    /// Current window title (`xdg_toplevel.title` or X11 `_NET_WM_NAME`).
    #[must_use]
    pub fn title(&self) -> String {
        if let Some(x11) = self.window.x11_surface() {
            return x11.title();
        }
        let Some(toplevel) = self.window.toplevel() else {
            return String::new();
        };
        with_states(toplevel.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok())
                .and_then(|d| d.title.clone())
                .unwrap_or_default()
        })
    }

    /// Export as NeoDesk's wire window representation.
    #[must_use]
    pub fn to_wire(&self, pid: Option<u32>, monitor: String, bbox: Option<Rectangle<i32, Logical>>) -> WireWindow {
        let wm_class = self.app_id();
        let initial_class = if self.initial_class.is_empty() { wm_class.clone() } else { self.initial_class.clone() };
        let (x, y, width, height) = bbox.map_or((0, 0, 0, 0), |r| (r.loc.x, r.loc.y, r.size.w, r.size.h));
        WireWindow {
            address: self.address.clone(),
            stable_id: self.stable_id.clone(),
            wm_class,
            initial_class,
            title: self.title(),
            workspace: if self.minimised { MINIMISED_WORKSPACE.to_owned() } else { self.workspace.clone() },
            pid,
            monitor,
            x,
            y,
            width,
            height,
            floating: self.floating,
            fullscreen: self.fullscreen,
        }
    }
}

/// Session lifecycle state (avoids boolean drift between locked and active states).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionLockState {
    /// Normal interactive desktop session.
    Unlocked,
    /// Locked via `ext-session-lock-v1` or `Super+L` — blocks all non-lock surfaces and input.
    Locked,
}

/// Native compositor Game Mode and hardware VRR status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GameModeStatus {
    /// Whether native compositor Game Mode is enabled (VRR + Direct Scanout + idle inhibit).
    pub enabled: bool,
    /// Whether at least one bare-metal DRM output currently has hardware VRR enabled.
    pub vrr_active: bool,
}

/// Complete live state of `neodesk-comp`.
pub struct NeoDeskComp {
    /// Wayland display handle.
    pub display_handle: DisplayHandle,
    /// `calloop` event loop handle.
    pub loop_handle: LoopHandle<'static, Self>,
    /// Signal used to request clean loop shutdown.
    pub loop_signal: LoopSignal,
    /// Compositor start timestamp (for monotonic frame timestamps).
    pub start_time: Instant,
    /// Desktop window space (visible windows on the active workspace).
    pub space: Space<Window>,
    /// Popup manager tracking XDG popups across toplevels and layer surfaces.
    pub popups: PopupManager,
    /// Core Wayland protocol states.
    pub compositor_state: CompositorState,
    /// `wl_shm` state.
    pub shm_state: ShmState,
    /// `xdg-shell` state.
    pub xdg_shell_state: XdgShellState,
    /// `wlr-layer-shell` state (drives `neodesk-bar` and `neodesk-shell` overlays).
    pub layer_shell_state: WlrLayerShellState,
    /// `xdg-decoration` state.
    pub xdg_decoration_state: XdgDecorationState,
    /// `wp-fractional-scale-v1` state.
    pub fractional_scale_state: FractionalScaleManagerState,
    /// `wl_data_device` clipboard and drag-and-drop state.
    pub data_device_state: DataDeviceState,
    /// `zwp_primary_selection` state.
    pub primary_selection_state: PrimarySelectionState,
    /// `ext-data-control-v1` clipboard manager protocol state (drives `neodesk clipboard` & `wl-clipboard`).
    pub ext_data_control_state: ExtDataControlState,
    /// `wlr-data-control-v1` legacy clipboard manager protocol state.
    pub wlr_data_control_state: WlrDataControlState,
    /// `ext-session-lock-v1` state.
    pub session_lock_state: SessionLockManagerState,
    /// `ext-idle-notify-v1` idle notification state (drives `neodesk-idle`).
    pub idle_notifier_state: IdleNotifierState<Self>,
    /// `zwp-idle-inhibit-v1` idle inhibition manager state.
    pub idle_inhibit_state: IdleInhibitManagerState,
    /// Surfaces currently holding an active `zwp_idle_inhibitor_v1`.
    pub idle_inhibitors: Vec<WlSurface>,
    /// `zwp-text-input-v3` state (IME and OSK text insertion).
    pub text_input_state: TextInputManagerState,
    /// `zwp-virtual-keyboard-v1` state (drives NeoDesk's native On-Screen Keyboard).
    pub virtual_keyboard_state: VirtualKeyboardManagerState,
    /// `zwp-pointer-constraints-v1` pointer lock & confinement state (FPS/3D gaming).
    pub pointer_constraints_state: PointerConstraintsState,
    /// `zwp-relative-pointer-v1` relative pointer motion state (FPS/3D gaming).
    pub relative_pointer_state: RelativePointerManagerState,
    /// `zwp-pointer-gestures-v1` touchpad swipe/pinch/hold gesture state.
    pub pointer_gestures_state: PointerGesturesState,
    /// `zwp-keyboard-shortcuts-inhibit-v1` game / VM shortcut inhibition state.
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    /// `wp-content-type-v1` game/video/photo surface hint state.
    pub content_type_state: ContentTypeState,
    /// `wp-alpha-modifier-v1` hardware surface opacity state.
    pub alpha_modifier_state: AlphaModifierState,
    /// Screencopy, output management, DPMS output power, Night Light gamma, and tearing control state.
    pub protocols: ProtocolState,
    /// Theme-matched frosted-glass tint & zero-idle-CPU cubic ease-out animation controller.
    pub effects: EffectsState,
    /// `wp-cursor-shape-v1` `HiDPI` cursor shape state.
    pub cursor_shape_state: CursorShapeManagerState,
    /// `xdg-activation-v1` launch focus activation state.
    pub xdg_activation_state: XdgActivationState,
    /// `wp-presentation-time` frame pacing feedback state.
    pub presentation_state: PresentationState,
    /// `zwp-linux-dmabuf-v1` zero-copy GPU buffer state.
    pub dmabuf_state: DmabufState,
    /// Active `DmabufGlobal` once a GPU renderer advertises its supported formats.
    pub dmabuf_global: Option<DmabufGlobal>,
    /// `ext-foreign-toplevel-list-v1` window list broadcast state.
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    /// `xwayland-shell-v1` rootless `XWayland` surface association state.
    pub xwayland_shell_state: XWaylandShellState,
    /// Active `X11Wm` instance once rootless `XWayland` reports ready.
    pub xwm: Option<X11Wm>,
    /// Active `XWayland` `DISPLAY` string (e.g. `":0"`), exported to spawned clients when running.
    pub xwayland_display: Option<String>,
    /// Native compositor Game Mode and hardware VRR state.
    pub game_mode: GameModeStatus,
    /// `wl_output` + `xdg-output` state.
    pub output_manager_state: OutputManagerState,
    /// `wp-viewporter` state.
    pub viewporter_state: ViewporterState,
    /// `wp-single-pixel-buffer-v1` state.
    pub single_pixel_buffer_state: SinglePixelBufferState,
    /// Input seat manager.
    pub seat_state: SeatState<Self>,
    /// Primary seat (`seat-0`).
    pub seat: Seat<Self>,
    /// Active outputs in layout order.
    pub outputs: Vec<Output>,
    /// Managed windows across all workspaces (including minimised windows).
    pub windows: Vec<ManagedWindow>,
    /// Active workspace name (`"1"`..`"9"` or named).
    pub active_workspace: String,
    /// Next numeric window ID.
    next_window_id: u64,
    /// Next focus rank counter.
    next_focus_rank: u64,
    /// Atomic session lock state — stays `Locked` even if the lock client disconnects abnormally.
    pub lock_status: SessionLockState,
    /// Lock surfaces mapped per output while locked.
    pub lock_surfaces: HashMap<String, LockSurface>,
    /// Current pointer position in logical output coordinates.
    pub pointer_location: Point<f64, Logical>,
    /// Current cursor image requested by the focused client (or default named arrow).
    pub cursor_status: CursorImageStatus,
    /// Tracks whether any non-modifier key was pressed while Super was held (for lone Super-tap).
    pub super_chord_dirty: bool,
    /// Native OS shortcuts loaded from `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`.
    pub shortcuts: ShortcutSet,
    /// Path to `shortcuts.toml`.
    pub shortcuts_path: PathBuf,
    /// Connected IPC event stream subscribers.
    pub event_subscribers: Vec<UnixStream>,
    /// Wayland socket name (`WAYLAND_DISPLAY`) advertised to launched child processes.
    pub wayland_socket_name: String,
    /// Control socket path (`NEODESK_COMP_SOCKET`).
    pub ipc_socket_path: PathBuf,
    /// Event socket path (`NEODESK_COMP_EVENTS_SOCKET`).
    pub events_socket_path: PathBuf,
    /// Whether the renderer needs to draw a new frame.
    pub needs_redraw: bool,
    /// Whether shutdown has been requested.
    pub should_quit: bool,
}

impl NeoDeskComp {
    /// Initialise a fresh compositor instance with all core Wayland protocols registered.
    #[must_use]
    pub fn new(
        display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, Self>,
        loop_signal: LoopSignal,
        wayland_socket_name: String,
        ipc_socket_path: PathBuf,
        events_socket_path: PathBuf,
    ) -> Self {
        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, vec![]);
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&display_handle);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&display_handle);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&display_handle);
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&display_handle);
        let ext_data_control_state =
            ExtDataControlState::new::<Self, _>(&display_handle, Some(&primary_selection_state), |_| true);
        let wlr_data_control_state =
            WlrDataControlState::new::<Self, _>(&display_handle, Some(&primary_selection_state), |_| true);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(&display_handle, |_| true);
        let idle_notifier_state = IdleNotifierState::new(&display_handle, loop_handle.clone());
        let idle_inhibit_state = IdleInhibitManagerState::new::<Self>(&display_handle);
        let text_input_state = TextInputManagerState::new::<Self>(&display_handle);
        let virtual_keyboard_state = VirtualKeyboardManagerState::new::<Self, _>(&display_handle, |_| true);
        let pointer_constraints_state = PointerConstraintsState::new::<Self>(&display_handle);
        let relative_pointer_state = RelativePointerManagerState::new::<Self>(&display_handle);
        let cursor_shape_state = CursorShapeManagerState::new::<Self>(&display_handle);
        let xdg_activation_state = XdgActivationState::new::<Self>(&display_handle);
        let presentation_state = PresentationState::new::<Self>(&display_handle, 1); // CLOCK_MONOTONIC
        let dmabuf_state = DmabufState::new();
        let foreign_toplevel_list_state = ForeignToplevelListState::new::<Self>(&display_handle);
        let xwayland_shell_state = XWaylandShellState::new::<Self>(&display_handle);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&display_handle);
        let viewporter_state = ViewporterState::new::<Self>(&display_handle);
        let single_pixel_buffer_state = SinglePixelBufferState::new::<Self>(&display_handle);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&display_handle, "seat-0");
        let _ = seat.add_keyboard(smithay::input::keyboard::XkbConfig::default(), 200, 25);
        seat.add_pointer();

        let shortcuts_path = paths::resolve()
            .map_or_else(|_| PathBuf::from(neodesk_core::shortcuts::FILE_NAME), |dirs| ShortcutSet::path(&dirs));
        let shortcuts = ShortcutSet::load_or_default(&shortcuts_path).unwrap_or_default();

        Self {
            loop_handle,
            loop_signal,
            start_time: Instant::now(),
            space: Space::default(),
            popups: PopupManager::default(),
            compositor_state,
            shm_state,
            xdg_shell_state,
            layer_shell_state,
            xdg_decoration_state,
            fractional_scale_state,
            data_device_state,
            primary_selection_state,
            ext_data_control_state,
            wlr_data_control_state,
            session_lock_state,
            idle_notifier_state,
            idle_inhibit_state,
            idle_inhibitors: Vec::new(),
            text_input_state,
            virtual_keyboard_state,
            pointer_constraints_state,
            relative_pointer_state,
            pointer_gestures_state: PointerGesturesState::new::<Self>(&display_handle),
            keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState::new::<Self>(&display_handle),
            content_type_state: ContentTypeState::new::<Self>(&display_handle),
            alpha_modifier_state: AlphaModifierState::new::<Self>(&display_handle),
            protocols: ProtocolState::register(&display_handle),
            effects: EffectsState::load_or_default(),
            display_handle,
            cursor_shape_state,
            xdg_activation_state,
            presentation_state,
            dmabuf_state,
            dmabuf_global: None,
            foreign_toplevel_list_state,
            xwayland_shell_state,
            xwm: None,
            xwayland_display: None,
            game_mode: GameModeStatus::default(),
            output_manager_state,
            viewporter_state,
            single_pixel_buffer_state,
            seat_state,
            seat,
            outputs: Vec::new(),
            windows: Vec::new(),
            active_workspace: DEFAULT_WORKSPACE.to_owned(),
            next_window_id: 1,
            next_focus_rank: 1,
            lock_status: SessionLockState::Unlocked,
            lock_surfaces: HashMap::new(),
            pointer_location: Point::from((0.0, 0.0)),
            cursor_status: CursorImageStatus::default_named(),
            super_chord_dirty: false,
            shortcuts,
            shortcuts_path,
            event_subscribers: Vec::new(),
            wayland_socket_name,
            ipc_socket_path,
            events_socket_path,
            needs_redraw: true,
            should_quit: false,
        }
    }

    /// Register a logical/physical output with the compositor and advertise its `wl_output` global.
    pub fn add_output(
        &mut self,
        name: &str,
        description: &str,
        width: i32,
        height: i32,
        refresh_mhz: i32,
        scale: f64,
    ) -> Output {
        let output = Output::new(
            name.to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "NeoDesk".to_owned(),
                model: description.to_owned(),
            },
        );
        let mode = OutputMode { size: (width, height).into(), refresh: refresh_mhz };
        let scale_val = if scale > 0.0 { Scale::Fractional(scale) } else { Scale::Integer(1) };
        output.change_current_state(Some(mode), Some(Transform::Normal), Some(scale_val), Some((0, 0).into()));
        output.set_preferred(mode);
        let _global = output.create_global::<Self>(&self.display_handle);
        self.outputs.push(output.clone());
        self.relayout_outputs();
        self.protocols.notify_outputs_changed(&self.outputs);
        self.needs_redraw = true;
        output
    }

    /// Remove a disconnected output (e.g. HDMI/USB-C monitor hot-unplug) and reflow remaining outputs.
    pub fn remove_output(&mut self, name: &str) -> bool {
        let Some(pos) = self.outputs.iter().position(|o| o.name() == name) else {
            return false;
        };
        let output = self.outputs.remove(pos);
        self.space.unmap_output(&output);
        self.lock_surfaces.remove(name);
        self.relayout_outputs();
        self.protocols.notify_outputs_changed(&self.outputs);
        self.relayout_workspace();
        self.needs_redraw = true;
        true
    }

    /// Lay out all active outputs left-to-right in logical space so multi-monitor workspaces never overlap.
    pub fn relayout_outputs(&mut self) {
        let mut cursor_x = 0_i32;
        for output in &self.outputs {
            let width = output.current_mode().map_or(1280, |m| {
                let scale = output.current_scale().fractional_scale().max(0.25);
                #[allow(clippy::cast_possible_truncation)] // logical output width fits in i32
                let logical_w = (f64::from(m.size.w) / scale).round() as i32;
                logical_w.max(1)
            });
            output.change_current_state(None, None, None, Some((cursor_x, 0).into()));
            self.space.map_output(output, (cursor_x, 0));
            cursor_x = cursor_x.saturating_add(width);
        }
    }

    /// Notify `ext-idle-notify-v1` listeners of fresh user input activity.
    pub fn notify_user_activity(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
    }

    /// Prune dead idle-inhibitor surfaces and synchronize `ext-idle-notify-v1` inhibition state.
    pub fn sync_idle_inhibitors(&mut self) {
        self.idle_inhibitors.retain(IsAlive::alive);
        self.idle_notifier_state.set_is_inhibited(!self.idle_inhibitors.is_empty() || self.game_mode.enabled);
    }

    /// Enable or disable native compositor Game Mode (VRR + Direct Scanout + idle inhibition).
    pub fn set_game_mode(&mut self, enabled: bool) {
        if self.game_mode.enabled == enabled {
            return;
        }
        self.game_mode.enabled = enabled;
        self.sync_idle_inhibitors();
        self.emit_event(&Event::GameModeChanged { enabled });
        self.needs_redraw = true;
    }

    /// Monotonic compositor uptime in milliseconds (for Wayland input/frame timestamps).
    #[must_use]
    pub fn elapsed_ms(&self) -> u32 {
        u32::try_from(self.start_time.elapsed().as_millis()).unwrap_or(u32::MAX)
    }

    /// Broadcast a typed event to all connected IPC event subscribers, pruning closed pipes.
    pub fn emit_event(&mut self, event: &Event) {
        if self.event_subscribers.is_empty() {
            return;
        }
        let Ok(mut payload) = serde_json::to_string(event) else {
            return;
        };
        payload.push('\n');
        let bytes = payload.as_bytes();
        self.event_subscribers.retain_mut(|stream| stream.write_all(bytes).is_ok());
    }

    /// Register a newly created XDG toplevel window, map it on the active workspace, and focus it.
    pub fn register_window(&mut self, window: Window) -> String {
        let id = self.next_window_id;
        self.next_window_id = self.next_window_id.saturating_add(1);
        let rank = self.bump_focus_rank();
        let address = format!("0x{id:x}");
        let stable_id = format!("neodesk-win-{id}");
        let workspace = self.active_workspace.clone();
        let mut managed = ManagedWindow {
            id,
            address: address.clone(),
            stable_id,
            window: window.clone(),
            workspace,
            minimised: false,
            fullscreen: false,
            floating: false,
            focus_rank: rank,
            initial_class: String::new(),
            foreign_handle: None,
        };
        managed.initial_class = managed.app_id();
        let handle = self.foreign_toplevel_list_state.new_toplevel::<Self>(managed.title(), managed.app_id());
        managed.foreign_handle = Some(handle);
        self.windows.push(managed);
        self.space.map_element(window, (0, 0), true);
        self.relayout_workspace();
        let wire = self.windows.iter().find(|w| w.address == address).map(|m| self.wire_window_for(m));
        self.focus_window_by_address(&address);
        if let Some(w) = wire {
            self.emit_event(&Event::WindowOpened { window: w });
        }
        address
    }

    /// Remove any managed window or lock surface whose underlying Wayland object has been destroyed.
    pub fn prune_closed_windows(&mut self) {
        self.lock_surfaces.retain(|_, surface| surface.alive());
        self.sync_idle_inhibitors();
        let mut closed = Vec::new();
        let mut removed_handles = Vec::new();
        self.windows.retain_mut(|m| {
            let alive = m.window.alive();
            if !alive {
                self.space.unmap_elem(&m.window);
                if let Some(handle) = m.foreign_handle.take() {
                    removed_handles.push(handle);
                }
                closed.push(m.address.clone());
            }
            alive
        });
        for handle in removed_handles {
            self.foreign_toplevel_list_state.remove_toplevel(&handle);
        }
        if !closed.is_empty() {
            for address in closed {
                self.emit_event(&Event::WindowClosed { address });
            }
            self.relayout_workspace();
            self.focus_top_on_active_workspace();
            self.needs_redraw = true;
        }
    }

    /// Handle one typed IPC [`Request`] and return its [`Reply`].
    pub fn handle_request(&mut self, request: Request) -> Reply {
        self.prune_closed_windows();
        match request {
            Request::Ping => Reply::Pong {
                compositor: COMPOSITOR_NAME.to_owned(),
                protocol: PROTOCOL_VERSION,
                active_workspace: self.active_workspace.clone(),
                locked: self.is_locked(),
            },
            Request::Monitors => Reply::Monitors { monitors: self.wire_monitors() },
            Request::Windows => Reply::Windows { windows: self.wire_windows() },
            Request::Workspaces => {
                Reply::Workspaces { workspaces: self.wire_workspaces(), active: self.active_workspace.clone() }
            }
            Request::ActiveWindow => Reply::ActiveWindow { window: self.active_wire_window() },
            Request::SnapWindow { address, floating, x, y, width, height } => {
                if self.snap_window_by_address(&address, floating, x, y, width, height) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::FocusWindow { address } => {
                if self.focus_window_by_address(&address) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::MinimiseWindow { address } => {
                if self.minimise_window_by_address(&address) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::RestoreWindow { address } => {
                if self.restore_window_by_address(&address) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::CloseWindow { address } => {
                if self.close_window_by_address(&address) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::SwitchWorkspace { workspace } => {
                if workspace.trim().is_empty() {
                    return Reply::Error { message: "workspace name cannot be empty".to_owned() };
                }
                self.switch_workspace(&workspace);
                Reply::Ok
            }
            Request::MoveWindowToWorkspace { address, workspace } => {
                if workspace.trim().is_empty() {
                    return Reply::Error { message: "workspace name cannot be empty".to_owned() };
                }
                if self.move_window_to_workspace(&address, &workspace) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::LockState => {
                Reply::LockState { locked: self.is_locked(), lock_client_alive: !self.lock_surfaces.is_empty() }
            }
            Request::SetGameMode { enabled } => {
                self.set_game_mode(enabled);
                Reply::Ok
            }
            Request::GameModeState => {
                Reply::GameModeState { enabled: self.game_mode.enabled, vrr_active: self.game_mode.vrr_active }
            }
            Request::ReloadShortcuts => match ShortcutSet::load_or_default(&self.shortcuts_path) {
                Ok(loaded) => {
                    self.shortcuts = loaded;
                    Reply::Ok
                }
                Err(err) => Reply::Error { message: err.to_string() },
            },
            Request::ExitSession => {
                self.should_quit = true;
                self.loop_signal.stop();
                Reply::Ok
            }
        }
    }

    /// Snapshot all outputs as [`WireMonitor`] records.
    #[must_use]
    pub fn wire_monitors(&self) -> Vec<WireMonitor> {
        self.outputs
            .iter()
            .enumerate()
            .map(|(idx, output)| {
                let mode = output.current_mode().unwrap_or(OutputMode { size: (1280, 800).into(), refresh: 60_000 });
                let loc = output.current_location();
                let transform = match output.current_transform() {
                    Transform::Normal => 0,
                    Transform::_90 => 1,
                    Transform::_180 => 2,
                    Transform::_270 => 3,
                    Transform::Flipped => 4,
                    Transform::Flipped90 => 5,
                    Transform::Flipped180 => 6,
                    Transform::Flipped270 => 7,
                };
                let refresh_hz = f64::from(mode.refresh) / 1000.0;
                let wire_mode = WireMode { width: i64::from(mode.size.w), height: i64::from(mode.size.h), refresh_hz };
                WireMonitor {
                    name: output.name(),
                    description: output.description(),
                    mode: wire_mode,
                    available_modes: vec![wire_mode],
                    x: i64::from(loc.x),
                    y: i64::from(loc.y),
                    scale: output.current_scale().fractional_scale(),
                    transform,
                    focused: idx == 0,
                    enabled: true,
                    vrr: false,
                    mirror_of: None,
                }
            })
            .collect()
    }

    /// Whether the session is currently locked.
    #[must_use]
    pub const fn is_locked(&self) -> bool {
        matches!(self.lock_status, SessionLockState::Locked)
    }

    fn client_pid_for(&self, m: &ManagedWindow) -> Option<u32> {
        if let Some(x11) = m.window.x11_surface() {
            return x11.pid();
        }
        let surface = m.window.toplevel().map(smithay::wayland::shell::xdg::ToplevelSurface::wl_surface)?;
        let client = self.display_handle.get_client(surface.id()).ok()?;
        let creds = client.get_credentials(&self.display_handle).ok()?;
        u32::try_from(creds.pid).ok()
    }

    /// Build a complete [`WireWindow`] snapshot including Unix PID, output connector, and geometry.
    #[must_use]
    pub fn wire_window_for(&self, m: &ManagedWindow) -> WireWindow {
        let pid = self.client_pid_for(m);
        let bbox = self.space.element_bbox(&m.window);
        let monitor = self.outputs.first().map_or_default(Output::name);
        m.to_wire(pid, monitor, bbox)
    }

    /// Snapshot all active and occupied workspaces sorted numerically (active workspace always included).
    #[must_use]
    pub fn wire_workspaces(&self) -> Vec<WireWorkspace> {
        let monitor = self.outputs.first().map_or_default(Output::name);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        counts.insert(self.active_workspace.clone(), 0);
        for m in &self.windows {
            if !m.minimised && !m.workspace.starts_with("special:") {
                *counts.entry(m.workspace.clone()).or_insert(0) += 1;
            }
        }
        let mut list: Vec<WireWorkspace> = counts
            .into_iter()
            .enumerate()
            .map(|(idx, (name, windows))| {
                let id = name.parse::<i64>().unwrap_or_else(|_| -(i64::try_from(idx + 1).unwrap_or(1)));
                WireWorkspace { active: name == self.active_workspace, id, name, monitor: monitor.clone(), windows }
            })
            .collect();
        list.sort_by_key(|w| w.id);
        list
    }

    /// Snapshot the currently focused non-minimised window on the active workspace, if any.
    #[must_use]
    pub fn active_wire_window(&self) -> Option<WireWindow> {
        self.windows
            .iter()
            .filter(|m| !m.minimised && m.workspace == self.active_workspace)
            .max_by_key(|m| m.focus_rank)
            .map(|m| self.wire_window_for(m))
    }

    /// Position and resize a window directly in logical pixels (native Window Snap).
    pub fn snap_window_by_address(
        &mut self,
        address: &str,
        floating: bool,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        self.windows[idx].floating = floating;
        self.windows[idx].fullscreen = false;
        let window = self.windows[idx].window.clone();
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                state.size = Some(Size::from((width.max(100), height.max(80))));
            });
            toplevel.send_configure();
        }
        self.space.map_element(window, Point::from((x, y)), true);
        self.needs_redraw = true;
        true
    }

    /// Snapshot all managed windows ordered most-recently-focused first.
    #[must_use]
    pub fn wire_windows(&self) -> Vec<WireWindow> {
        let mut sorted: Vec<&ManagedWindow> = self.windows.iter().collect();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.focus_rank));
        sorted.into_iter().map(|m| self.wire_window_for(m)).collect()
    }

    /// Focus a window by address, switching workspaces or restoring it if minimised.
    pub fn focus_window_by_address(&mut self, address: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        let target_ws = self.windows[idx].workspace.clone();
        if self.windows[idx].minimised {
            self.windows[idx].minimised = false;
            self.windows[idx].workspace.clone_from(&self.active_workspace);
        } else if target_ws != self.active_workspace {
            self.switch_workspace(&target_ws);
        }
        let rank = self.bump_focus_rank();
        self.windows[idx].focus_rank = rank;
        let window = self.windows[idx].window.clone();
        self.space.map_element(window.clone(), (0, 0), true);
        self.relayout_workspace();
        let wire = self.wire_window_for(&self.windows[idx]);
        if !self.is_locked()
            && let Some(keyboard) = self.seat.get_keyboard()
            && let Some(toplevel) = window.toplevel()
        {
            keyboard.set_focus(self, Some(toplevel.wl_surface().clone()), SERIAL_COUNTER.next_serial());
        }
        self.emit_event(&Event::ActiveWindowChanged {
            address: Some(wire.address),
            wm_class: Some(wire.wm_class),
            title: Some(wire.title),
            pid: wire.pid,
        });
        self.needs_redraw = true;
        true
    }

    /// Minimise a window natively without destroying it.
    pub fn minimise_window_by_address(&mut self, address: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        if !self.windows[idx].minimised {
            self.windows[idx].minimised = true;
            self.space.unmap_elem(&self.windows[idx].window);
            self.relayout_workspace();
            self.focus_top_on_active_workspace();
            self.needs_redraw = true;
        }
        true
    }

    /// Restore a minimised window back onto the active workspace and focus it.
    pub fn restore_window_by_address(&mut self, address: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        self.windows[idx].minimised = false;
        self.windows[idx].workspace.clone_from(&self.active_workspace);
        self.focus_window_by_address(address)
    }

    /// Ask a window to close cleanly via `xdg_toplevel.close`.
    pub fn close_window_by_address(&mut self, address: &str) -> bool {
        let Some(managed) = self.windows.iter().find(|w| w.address == address) else {
            return false;
        };
        if let Some(toplevel) = managed.window.toplevel() {
            toplevel.send_close();
        }
        true
    }

    /// Switch active workspace, updating visible windows in [`Space`].
    pub fn switch_workspace(&mut self, workspace: &str) {
        if self.active_workspace == workspace {
            return;
        }
        let old_num = self.active_workspace.parse::<i64>().unwrap_or(1);
        let new_num = workspace.parse::<i64>().unwrap_or(1);
        workspace.clone_into(&mut self.active_workspace);
        self.effects.start_workspace_slide(if new_num >= old_num { 1.0 } else { -1.0 });
        for m in &self.windows {
            if !m.minimised && m.workspace == self.active_workspace {
                self.space.map_element(m.window.clone(), (0, 0), false);
            } else {
                self.space.unmap_elem(&m.window);
            }
        }
        self.relayout_workspace();
        self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        self.focus_top_on_active_workspace();
        self.needs_redraw = true;
    }

    /// Move a window silently onto `workspace` without switching active focus to that workspace.
    pub fn move_window_to_workspace(&mut self, address: &str, workspace: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        workspace.clone_into(&mut self.windows[idx].workspace);
        self.windows[idx].minimised = false;
        if workspace == self.active_workspace {
            self.space.map_element(self.windows[idx].window.clone(), (0, 0), false);
        } else {
            self.space.unmap_elem(&self.windows[idx].window);
        }
        self.relayout_workspace();
        self.focus_top_on_active_workspace();
        self.needs_redraw = true;
        true
    }

    /// Compute the usable work area on the primary output after subtracting all `wlr-layer-shell` exclusive zones
    /// (such as `neodesk-bar` and the 30 px Slide-Out App Menu Bar Tray when open).
    #[must_use]
    pub fn usable_work_area(&self) -> Rectangle<i32, Logical> {
        let Some(output) = self.outputs.first() else {
            return Rectangle::new((0, 0).into(), (1280, 800).into());
        };
        let map = layer_map_for_output(output);
        map.non_exclusive_zone()
    }

    /// Tile all non-minimised, non-floating windows on the active workspace inside [`Self::usable_work_area`].
    pub fn relayout_workspace(&mut self) {
        let area = self.usable_work_area();
        let visible: Vec<usize> = self
            .windows
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.minimised && m.workspace == self.active_workspace)
            .map(|(i, _)| i)
            .collect();
        if visible.is_empty() {
            return;
        }
        let count = i32::try_from(visible.len()).unwrap_or(1).max(1);
        let total_gap = TILE_GAP_PX * (count + 1);
        let tile_w = ((area.size.w - total_gap) / count).max(120);
        let tile_h = (area.size.h - TILE_GAP_PX * 2).max(120);
        for (slot, idx) in visible.into_iter().enumerate() {
            let slot_i32 = i32::try_from(slot).unwrap_or(0);
            let managed = &self.windows[idx];
            let (loc, size) = if managed.fullscreen {
                let out_size =
                    self.outputs.first().and_then(|o| self.space.output_geometry(o)).map_or(area.size, |g| g.size);
                (Point::from((0, 0)), out_size)
            } else {
                let x = area.loc.x + TILE_GAP_PX + slot_i32 * (tile_w + TILE_GAP_PX);
                let y = area.loc.y + TILE_GAP_PX;
                (Point::from((x, y)), Size::from((tile_w, tile_h)))
            };
            self.space.map_element(managed.window.clone(), loc, false);
            if let Some(toplevel) = managed.window.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.size = Some(size);
                });
                toplevel.send_pending_configure();
            }
        }
        self.needs_redraw = true;
    }

    /// Focus the most recently focused visible window on the active workspace (or clear focus if none).
    pub fn focus_top_on_active_workspace(&mut self) {
        let next = self
            .windows
            .iter()
            .filter(|m| !m.minimised && m.workspace == self.active_workspace)
            .max_by_key(|m| m.focus_rank)
            .map(|m| (m.address.clone(), m.window.clone(), self.wire_window_for(m)));
        if let Some((_, window, wire)) = next {
            if !self.is_locked()
                && let Some(keyboard) = self.seat.get_keyboard()
                && let Some(toplevel) = window.toplevel()
            {
                keyboard.set_focus(self, Some(toplevel.wl_surface().clone()), SERIAL_COUNTER.next_serial());
            }
            self.emit_event(&Event::ActiveWindowChanged {
                address: Some(wire.address),
                wm_class: Some(wire.wm_class),
                title: Some(wire.title),
                pid: wire.pid,
            });
        } else {
            if !self.is_locked()
                && let Some(keyboard) = self.seat.get_keyboard()
            {
                keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
            }
            self.emit_event(&Event::ActiveWindowChanged { address: None, wm_class: None, title: None, pid: None });
        }
    }

    /// Address of the currently highest-ranked visible window on the active workspace.
    #[must_use]
    pub fn focused_window_address(&self) -> Option<String> {
        self.windows
            .iter()
            .filter(|m| !m.minimised && m.workspace == self.active_workspace)
            .max_by_key(|m| m.focus_rank)
            .map(|m| m.address.clone())
    }

    /// Match a live keyboard event against [`Self::shortcuts`] and run its [`Action`] if matched.
    pub fn try_shortcut(&mut self, modifiers: Modifiers, keysym_name: &str, is_release: bool) -> bool {
        if self.is_locked() {
            return false; // never execute desktop shortcuts while locked
        }
        let Some(action) = self.shortcuts.match_input(modifiers, keysym_name, is_release).map(|s| s.action.clone())
        else {
            return false;
        };
        self.execute_action(&action);
        true
    }

    /// Execute a built-in compositor [`Action`] or spawn an external program with compositor env vars.
    pub fn execute_action(&mut self, action: &Action) {
        match action {
            Action::MinimiseFocused => {
                if let Some(addr) = self.focused_window_address() {
                    self.minimise_window_by_address(&addr);
                }
            }
            Action::CloseFocused => {
                if let Some(addr) = self.focused_window_address() {
                    self.close_window_by_address(&addr);
                }
            }
            Action::ToggleFullscreen => {
                if let Some(addr) = self.focused_window_address()
                    && let Some(m) = self.windows.iter_mut().find(|w| w.address == addr)
                {
                    m.fullscreen = !m.fullscreen;
                    self.relayout_workspace();
                }
            }
            Action::ToggleFloating => {
                if let Some(addr) = self.focused_window_address()
                    && let Some(m) = self.windows.iter_mut().find(|w| w.address == addr)
                {
                    m.floating = !m.floating;
                    self.relayout_workspace();
                }
            }
            Action::SwitchWorkspace(ws) => self.switch_workspace(ws),
            Action::MoveToWorkspace(ws) => {
                if let Some(addr) = self.focused_window_address() {
                    self.move_window_to_workspace(&addr, ws);
                }
            }
            Action::FocusDirection(dir) => self.focus_direction(*dir),
            Action::LockSession => {
                self.lock_status = SessionLockState::Locked;
                self.clear_client_focus();
                self.emit_event(&Event::LockChanged { locked: true });
                self.spawn_client(&["neodesk-lock".to_owned()]);
            }
            Action::ExitSession => {
                self.should_quit = true;
                self.loop_signal.stop();
            }
            Action::Command(argv) => self.spawn_client(argv),
        }
    }

    /// Cycle focus horizontally/vertically across visible windows on the active workspace.
    fn focus_direction(&mut self, dir: Direction) {
        let visible: Vec<String> = self
            .windows
            .iter()
            .filter(|m| !m.minimised && m.workspace == self.active_workspace)
            .map(|m| m.address.clone())
            .collect();
        if visible.len() < 2 {
            return;
        }
        let current = self.focused_window_address();
        let pos = current.and_then(|c| visible.iter().position(|a| *a == c)).unwrap_or(0);
        let next = match dir {
            Direction::Right | Direction::Down => (pos + 1) % visible.len(),
            Direction::Left | Direction::Up => (pos + visible.len() - 1) % visible.len(),
        };
        self.focus_window_by_address(&visible[next]);
    }

    /// Spawn a child Wayland client with `WAYLAND_DISPLAY`, `NEODESK_COMP_SOCKET`, and `NEODESK_COMP_EVENTS_SOCKET`.
    pub fn spawn_client(&self, argv: &[String]) {
        if argv.is_empty() {
            return;
        }
        let mut env: HashMap<String, String> = std::env::vars().collect();
        env.insert("WAYLAND_DISPLAY".to_owned(), self.wayland_socket_name.clone());
        if let Some(display) = &self.xwayland_display {
            env.insert("DISPLAY".to_owned(), display.clone());
        }
        env.insert(
            neodesk_core::compositor::neodesk::SOCKET_VAR.to_owned(),
            self.ipc_socket_path.to_string_lossy().into_owned(),
        );
        env.insert(
            neodesk_core::compositor::neodesk::EVENTS_SOCKET_VAR.to_owned(),
            self.events_socket_path.to_string_lossy().into_owned(),
        );
        let _ = neodesk_core::launching::spawn(argv, Some(&env));
    }

    /// Clear keyboard & pointer focus from all normal clients (used atomically on session lock).
    pub fn clear_client_focus(&mut self) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
        self.needs_redraw = true;
    }

    /// Focus a lock surface directly when locked.
    pub fn focus_lock_surface(&mut self, surface: &WlSurface) {
        if self.is_locked()
            && let Some(keyboard) = self.seat.get_keyboard()
        {
            keyboard.set_focus(self, Some(surface.clone()), SERIAL_COUNTER.next_serial());
        }
    }

    /// Refresh initial class and `ext-foreign-toplevel-list-v1` metadata when a client updates title/`app_id`.
    pub fn refresh_window_metadata(&mut self, surface: &WlSurface) {
        for managed in &mut self.windows {
            if managed.window.toplevel().is_some_and(|t| t.wl_surface().id() == surface.id()) {
                let app_id = managed.app_id();
                let title = managed.title();
                if managed.initial_class.is_empty() {
                    managed.initial_class.clone_from(&app_id);
                }
                if let Some(handle) = &managed.foreign_handle {
                    handle.send_title(&title);
                    handle.send_app_id(&app_id);
                    handle.send_done();
                }
                break;
            }
        }
    }

    fn bump_focus_rank(&mut self) -> u64 {
        let rank = self.next_focus_rank;
        self.next_focus_rank = self.next_focus_rank.saturating_add(1);
        rank
    }
}
