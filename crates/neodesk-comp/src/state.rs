// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Core compositor state, window/workspace management, native shortcuts, and atomic session locking.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use neodesk_core::compositor::monitors::{
    MonitorStore, PrimaryCandidate, choose_primary_monitor, validate_monitor_config,
};
use neodesk_core::compositor::neodesk::{
    Event, Reply, Request, WireIdleInhibitor, WireMode, WireMonitor, WireWindow, WireWorkspace,
};
use neodesk_core::compositor::{MINIMISED_WORKSPACE, Mode, MonitorConfig};
use neodesk_core::config;
use neodesk_core::paths;
use neodesk_core::session::Ending;
use neodesk_core::shortcuts::{Action, Direction, Modifiers, ShortcutSet};
use smithay::backend::drm::DrmNode;
use smithay::backend::input::{ButtonState, InputTime, KeyState, TouchSlot};
use smithay::desktop::utils::{bbox_from_surface_tree, send_frames_surface_tree};
use smithay::desktop::{
    PopupKind, PopupManager, Space, Window, WindowSurfaceType, find_popup_root_surface, get_popup_toplevel_coords,
    layer_map_for_output,
};
use smithay::input::dnd::GrabType;
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::input::pointer::{ButtonEvent, CursorIcon, CursorImageStatus, MotionEvent};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, LoopSignal, Mode as Poll, PostAction};
use smithay::reexports::rustix::process::{Pid, PidfdFlags, pidfd_open};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason, GlobalId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::{Clock, IsAlive, Logical, Monotonic, Physical, Point, Rectangle, SERIAL_COUNTER, Size, Transform};
use smithay::wayland::alpha_modifier::{AlphaModifierState, AlphaModifierSurfaceCachedState};
use smithay::wayland::commit_timing::{CommitTimerBarrierStateUserData, CommitTimingManagerState, Timestamp};
use smithay::wayland::compositor::{
    CompositorClientState, CompositorState, TraversalAction, get_parent, get_role, with_states,
    with_surface_tree_downward,
};
use smithay::wayland::content_type::ContentTypeState;
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState};
use smithay::wayland::drm_lease::{DrmLease, DrmLeaseBuilder, DrmLeaseRequest, DrmLeaseState, LeaseRejected};
use smithay::wayland::drm_syncobj::DrmSyncobjState;
use smithay::wayland::fifo::{FifoBarrierCachedState, FifoManagerState};
use smithay::wayland::fixes::FixesState;
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState};
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::input_method::{InputMethodManagerState, PopupSurface as InputMethodPopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::security_context::{SecurityContext, SecurityContextState};
use smithay::wayland::selection::data_device::{DataDeviceState, set_data_device_focus};
use smithay::wayland::selection::ext_data_control::DataControlState as ExtDataControlState;
use smithay::wayland::selection::primary_selection::{PrimarySelectionState, set_primary_focus};
use smithay::wayland::selection::wlr_data_control::DataControlState as WlrDataControlState;
use smithay::wayland::session_lock::{LockSurface, SessionLockManagerState};
use smithay::wayland::shell::wlr_layer::{LAYER_SURFACE_ROLE, WlrLayerShellState};
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::dialog::XdgDialogState;
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState, XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::tablet_manager::TabletManagerState;
use smithay::wayland::text_input::{TextInputManagerState, TextInputSeat};
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xdg_foreign::XdgForeignState;
use smithay::wayland::xdg_system_bell::XdgSystemBellState;
use smithay::wayland::xdg_toplevel_tag::XdgToplevelTagManager;
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::{X11Surface, X11Wm};

use crate::backend::later;
use crate::closing::Answer;
use crate::effects::{EffectsState, WindowTransition};
use crate::protocols::ProtocolState;

/// Compositor protocol revision returned by `Ping`.
pub const PROTOCOL_VERSION: u32 = 1;
/// Compositor name advertised in IPC replies.
pub const COMPOSITOR_NAME: &str = "neodesk-comp";
/// Default initial workspace name.
pub const DEFAULT_WORKSPACE: &str = "1";
/// The logical output size assumed before any output exists.
const FALLBACK_OUTPUT_SIZE: (i32, i32) = (1280, 800);
/// A snap zone covering at least this percentage of the usable area along a side counts as that whole side.
const SNAP_FULL_SIDE_PERCENT: i32 = 85;
/// The `xdg_toplevel` states a tiled window carries (GTK then drops its own shadow and corner rounding, and the
/// compositor draws the border and rounding instead, as Hyprland does).
const TILED_STATES: [xdg_toplevel::State; 4] = [
    xdg_toplevel::State::TiledLeft,
    xdg_toplevel::State::TiledRight,
    xdg_toplevel::State::TiledTop,
    xdg_toplevel::State::TiledBottom,
];
/// Workspace-name prefix for hidden drop-down overlay (scratchpad) windows.
pub const SCRATCHPAD_PREFIX: &str = "special:";
/// Grace period between disabling a `wl_output` global (`global_remove`) and freeing it, so clients with an in-flight
/// `wl_registry.bind` are never killed by a race.
const GLOBAL_REMOVAL_GRACE: Duration = Duration::from_secs(5);

/// Set whenever any Wayland client disconnects so [`NeoDeskComp::reap_dead_selections`] sweeps
/// orphaned clipboard / primary selection sources immediately (`H185`).
static CLIENT_DISCONNECTED: AtomicBool = AtomicBool::new(false);

/// Per-client Wayland state attached when a client connects to the compositor socket.
#[derive(Default)]
pub struct ClientState {
    /// Smithay compositor surface tracking state.
    pub compositor_state: CompositorClientState,
    /// Optional `wp_security_context_v1` sandbox identity when connected via a sandboxed listener
    /// (Flatpak, Bubblewrap, container runtimes).
    pub security_context: Option<SecurityContext>,
}

impl ClientState {
    /// True when this Wayland client connected through a `wp_security_context_v1` sandboxed socket.
    #[must_use]
    pub const fn is_sandboxed(&self) -> bool {
        self.security_context.is_some()
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        CLIENT_DISCONNECTED.store(true, Ordering::Release);
    }
}

/// Output and anchor rectangle used to constrain an `xdg_popup` within screen bounds.
struct PopupConstraintContext {
    output: Output,
    root_origin: Point<i32, Logical>,
    bounds: Rectangle<i32, Logical>,
}

/// Surface buffer lifecycle for a managed window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceMappingState {
    /// Initial `xdg_toplevel` created and awaiting its first non-null buffer commit.
    PendingInitialBuffer,
    /// Currently mapped with a live buffer (or mapped X11 window).
    Mapped,
    /// Explicitly unmapped via a null-buffer commit (hidden or closed by the client).
    Unmapped,
}

/// Maximum time to hold an already-mapped window at its prior location awaiting a synchronized resized commit
/// before falling back for dead/unresponsive clients (`#120`).
const PENDING_TILE_SYNC_TIMEOUT: Duration = Duration::from_millis(1000);

/// Per-output DRM `VBlank` phase used to let high-rate mailbox explicit-sync commits release
/// superseded unrendered buffers immediately while a page flip is already in flight (`#521`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OutputVblankPhase {
    /// True while a DRM page flip is queued on this output awaiting `VBlank`.
    pub waiting_vblank: bool,
    /// Monotonic counter incremented each time a new page flip is queued on this output.
    pub frame_seq: u64,
}

/// Pending atomic location update awaiting the client's matching `xdg_surface.ack_configure` + buffer commit.
#[derive(Debug, Clone, Copy)]
pub struct PendingTileLocation {
    /// Configure serial sent alongside the new target size.
    pub serial: smithay::utils::Serial,
    /// Target logical origin once the client commits its resized buffer.
    pub location: Point<i32, Logical>,
    /// Target logical size sent in the configure.
    pub size: Size<i32, Logical>,
    /// Target tile clip rectangle applied atomically alongside `location` so the old buffer is never clipped early.
    pub tile_rect: Option<Rectangle<i32, Logical>>,
    /// Timestamp when the synchronized relocate was queued.
    pub queued_at: Instant,
}

/// Metadata tracked alongside each mapped XDG toplevel window.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent window lifecycle & layout flags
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
    /// Monotonic focus counter (higher = more recently focused).
    pub focus_rank: u64,
    /// First non-empty app ID observed when the window mapped.
    pub initial_class: String,
    /// `ext-foreign-toplevel-list-v1` handle broadcast to bars/docks/switchers.
    pub foreign_handle: Option<ForeignToplevelHandle>,
    /// Where the window's frame (its geometry) last was on screen: reported while it sits on another workspace,
    /// so workspace thumbnails show it where it will reappear (as Hyprland reported `at`/`size`).
    pub last_frame: Option<Rectangle<i32, Logical>>,
    /// Last observed `(min_size, max_size)` Wayland `xdg_toplevel` constraints so dynamic resizes
    /// (e.g. a Win32 dialog expanding an "Advanced Options" section) trigger immediate re-tiling.
    pub last_size_bounds: (Size<i32, Logical>, Size<i32, Logical>),
    /// Last observed natural geometry of a floating child/dialog window so it re-centers cleanly once mapped.
    pub last_floating_size: Size<i32, Logical>,
    /// Whether this window was last treated as an auxiliary tiny (`<= 4x4`) helper surface excluded from tiling.
    pub auxiliary_tiny: bool,
    /// Surface buffer mapping lifecycle (handles Wayland null-buffer unmap/remap cleanly).
    pub mapping: SurfaceMappingState,
    /// Whether the app answered when it was asked to close the window.
    pub answer: Answer,
    /// Synchronized target location held until the client commits the matching resized buffer.
    pub pending_tile_loc: Option<PendingTileLocation>,
    /// Assigned tiled cell in global logical coordinates (`None` for floating/auxiliary windows).
    pub tile_rect: Option<Rectangle<i32, Logical>>,
    /// True when the client declared this toplevel as a modal dialog via `xdg_dialog_v1::set_modal`.
    pub modal_dialog: bool,
    /// True when the user explicitly floated this window (e.g. Shift-menu Float/Tile toggle).
    pub user_floating: bool,
    /// True when the user explicitly forced an auto-floated dialog back into tiling (`H253`).
    pub user_tiled: bool,
    /// User-dragged logical origin for a floating dialog/modal (`None` = auto-center over parent).
    pub floating_pos: Option<Point<i32, Logical>>,
    /// User-resized logical size for a floating dialog/modal (`None` = natural client size).
    pub floating_size: Option<Size<i32, Logical>>,
    /// The place that a centered dialog found beside the others (`None` = it has not looked for one yet).
    pub cascade: Option<Cascade>,
    /// Active smooth geometry morph & GPU snapshot cross-dissolve transition (`H190`).
    pub transition: Option<WindowTransition>,
}

/// Where a centered dialog went so that it does not hide another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cascade {
    /// The size that the dialog had when it looked for its place.
    pub size: Size<i32, Logical>,
    /// How many steps that is beside the center.
    pub steps: i32,
}

impl ManagedWindow {
    /// Current interpolated visual rectangle when a smooth resize/shape transition is active (`H190`).
    #[must_use]
    pub fn active_visual_rect(&self, now: Instant) -> Option<Rectangle<i32, Logical>> {
        self.transition.filter(|tr| tr.is_active(now)).map(|tr| tr.current_rect_i32(now))
    }
    /// Whether this window is currently visible (neither minimised nor unmapped by a null buffer).
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        !self.minimised && !matches!(self.mapping, SurfaceMappingState::Unmapped)
    }

    /// Whether this window is currently unmapped via a Wayland null-buffer commit.
    #[must_use]
    pub const fn is_unmapped(&self) -> bool {
        matches!(self.mapping, SurfaceMappingState::Unmapped)
    }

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

    /// Current Wayland `xdg_toplevel` `(min_size, max_size)` constraints (`0` = unconstrained).
    #[must_use]
    pub fn toplevel_size_bounds(&self) -> (Size<i32, Logical>, Size<i32, Logical>) {
        let Some(toplevel) = self.window.toplevel() else {
            return (Size::default(), Size::default());
        };
        with_states(toplevel.wl_surface(), |states| {
            let mut cached = states.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let current = cached.current();
            (current.min_size, current.max_size)
        })
    }

    /// True when this window is a tiny auxiliary/message-pump surface (`<= 4x4` px, such as `WiX`
    /// Burn's invisible `1x1` helper window) or Wine's empty-title `explorer.exe` tray dock stub
    /// that should not claim a tiling slot in the dwindle tree.
    #[must_use]
    pub fn is_auxiliary_tiny(&self) -> bool {
        let (_, max_sz) = self.toplevel_size_bounds();
        if (max_sz.w > 0 && max_sz.w <= 4) || (max_sz.h > 0 && max_sz.h <= 4) {
            return true;
        }
        // Wine spawns an untitled `explorer.exe` system-tray dock window whenever any Windows app
        // registers a notification icon (real Wine Explorer windows always carry a non-empty title).
        // Excluding it unconditionally (regardless of any subsequent tiled configure size) ensures
        // tray-icon stubs can never split a workspace in half with a giant white box.
        if self.app_id().eq_ignore_ascii_case("explorer.exe") && self.title().trim().is_empty() {
            return true;
        }
        // Any untitled Windows `.exe` tray/notification icon surface (<= 48x48) must stay auxiliary.
        if self.app_id().to_ascii_lowercase().ends_with(".exe") && self.title().trim().is_empty() {
            let sz = self.window.geometry().size;
            if sz.w > 0 && sz.h > 0 && sz.w <= 48 && sz.h <= 48 {
                return true;
            }
        }
        let Some(surface) = self.window.wl_surface() else {
            return false;
        };
        // A surface whose client explicitly set `wp_alpha_modifier_v1` multiplier = 0 (100%
        // invisible, e.g. hidden IPC/helper windows) must never claim a tiling cell.
        let alpha_zero = with_states(&surface, |states| {
            states.cached_state.get::<AlphaModifierSurfaceCachedState>().current().multiplier() == Some(0)
        });
        if alpha_zero {
            return true;
        }
        let has_buffer =
            smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |s| s.buffer().is_some())
                .unwrap_or(false);
        if !has_buffer {
            return false;
        }
        let geo = self.window.geometry().size;
        geo.w > 0 && geo.h > 0 && (geo.w <= 4 || geo.h <= 4)
    }

    /// True when this window has fixed size constraints (`min_size == max_size > 0`), characteristic
    /// of modal/owned Win32 & toolkit dialogs.
    #[must_use]
    pub fn is_fixed_size(&self) -> bool {
        if self.window.toplevel().is_some() {
            let (min_sz, max_sz) = self.toplevel_size_bounds();
            return min_sz.w > 0 && min_sz.w == max_sz.w && min_sz.h > 0 && min_sz.h == max_sz.h;
        }
        if let Some(x11) = self.window.x11_surface() {
            return x11.size_hints().is_some_and(|hints| match (hints.min_size, hints.max_size) {
                (Some((min_w, min_h)), Some((max_w, max_h))) => {
                    min_w > 0 && min_w == max_w && min_h > 0 && min_h == max_h
                }
                _ => false,
            });
        }
        false
    }

    /// True when the client declares fixed or small bounded dialog dimensions (`min_size == max_size`
    /// within dialog/utility bounds, or explicit `max_size <= 720x560`) so the window floats centered
    /// above the workspace even when spawned from a background tray app with no tiled parent (`H253`).
    #[must_use]
    pub fn is_small_dialog_bounds(&self) -> bool {
        if let Some(_toplevel) = self.window.toplevel() {
            let (min_sz, max_sz) = self.toplevel_size_bounds();
            let fixed_small = min_sz.w > 0
                && min_sz.w == max_sz.w
                && min_sz.h > 0
                && min_sz.h == max_sz.h
                && min_sz.w <= 960
                && min_sz.h <= 760;
            let bounded_dialog = max_sz.w > 0 && max_sz.w <= 720 && max_sz.h > 0 && max_sz.h <= 560;
            return fixed_small || bounded_dialog;
        }
        if let Some(x11) = self.window.x11_surface() {
            return x11.size_hints().is_some_and(|hints| {
                let fixed_small = match (hints.min_size, hints.max_size) {
                    (Some((min_w, min_h)), Some((max_w, max_h))) => {
                        min_w > 0 && min_w == max_w && min_h > 0 && min_h == max_h && min_w <= 960 && min_h <= 760
                    }
                    _ => false,
                };
                let bounded_dialog =
                    hints.max_size.is_some_and(|(max_w, max_h)| max_w > 0 && max_w <= 720 && max_h > 0 && max_h <= 560);
                fixed_small || bounded_dialog
            });
        }
        false
    }

    /// Whether the app says that the window this dialog belongs to can't be used before the dialog is answered
    /// (`xdg_dialog_v1::set_modal`, X11 `_NET_WM_STATE_MODAL`).
    #[must_use]
    pub fn is_modal(&self) -> bool {
        self.modal_dialog || self.window.x11_surface().is_some_and(X11Surface::is_modal)
    }

    /// True when this window is explicitly declared as a child, transient, modal dialog, file picker,
    /// splash, or popup window (`xdg_toplevel::set_parent`, `xdg_dialog_v1::set_modal`, X11
    /// `WM_TRANSIENT_FOR`, X11 dialog/utility/splash/popup types, portal/auth pickers, or user-floated).
    #[must_use]
    pub fn is_floating_child(&self) -> bool {
        if self.is_modal() || self.user_floating {
            return true;
        }
        if let Some(toplevel) = self.window.toplevel()
            && toplevel.parent().is_some()
        {
            return true;
        }
        if let Some(x11) = self.window.x11_surface() {
            if x11.is_transient_for().is_some() {
                return true;
            }
            if matches!(
                x11.window_type(),
                Some(
                    smithay::xwayland::xwm::WmWindowType::Dialog
                        | smithay::xwayland::xwm::WmWindowType::Utility
                        | smithay::xwayland::xwm::WmWindowType::Splash
                        | smithay::xwayland::xwm::WmWindowType::Menu
                        | smithay::xwayland::xwm::WmWindowType::PopupMenu
                        | smithay::xwayland::xwm::WmWindowType::DropdownMenu
                        | smithay::xwayland::xwm::WmWindowType::Tooltip
                        | smithay::xwayland::xwm::WmWindowType::Notification
                )
            ) {
                return true;
            }
        }
        Self::is_floating_dialog_identity(&self.app_id(), &self.title())
    }

    /// Recognize system file pickers, portal choosers, authentication prompts, and modal utilities
    /// that spawn in a separate helper process (different PID, often without `set_parent`).
    #[must_use]
    pub fn is_floating_dialog_identity(app_id: &str, title: &str) -> bool {
        let lower_id = app_id.trim().to_ascii_lowercase();
        if matches!(
            lower_id.as_str(),
            "kdialog" | "zenity" | "yad" | "gcr-prompter" | "neodesk-filechooser" | "waydroid.inputmethod"
        ) || lower_id.starts_with("xdg-desktop-portal")
            || lower_id.starts_with("org.freedesktop.impl.portal")
            || lower_id.starts_with("polkit-")
            || lower_id.starts_with("pinentry")
            || lower_id.ends_with(".filechooser")
            || lower_id.ends_with(".inputmethod")
        {
            return true;
        }
        let lower_title = title.trim().to_ascii_lowercase();
        matches!(
            lower_title.as_str(),
            "open file"
                | "open files"
                | "open folder"
                | "save as"
                | "save file"
                | "choose file"
                | "choose files"
                | "select file"
                | "select files"
                | "select folder"
                | "select directory"
                | "pick a file"
                | "authentication required"
                | "print"
                | "page setup"
        ) || lower_title.starts_with("save as ")
            || lower_title.starts_with("open file ")
    }

    /// True when this window is a popup, tooltip, menu, notification, splash overlay, or thin
    /// (`<= 4 px`) auxiliary shadow/border helper whose own alpha/drop-shadow geometry must be
    /// composited verbatim without a compositor border, glow, or rounded clip around its bounds.
    #[must_use]
    pub fn is_undecorated_popup(&self) -> bool {
        if self.is_auxiliary_tiny() {
            return true;
        }
        self.window.x11_surface().is_some_and(|x11| {
            matches!(
                x11.window_type(),
                Some(
                    smithay::xwayland::xwm::WmWindowType::Splash
                        | smithay::xwayland::xwm::WmWindowType::Menu
                        | smithay::xwayland::xwm::WmWindowType::PopupMenu
                        | smithay::xwayland::xwm::WmWindowType::DropdownMenu
                        | smithay::xwayland::xwm::WmWindowType::Tooltip
                        | smithay::xwayland::xwm::WmWindowType::Notification
                )
            )
        })
    }

    /// Export as NeoDesk's wire window representation.
    #[must_use]
    pub fn to_wire(&self, pid: Option<u32>, monitor: String, frame: Option<Rectangle<i32, Logical>>) -> WireWindow {
        let wm_class = self.app_id();
        let initial_class = if self.initial_class.is_empty() { wm_class.clone() } else { self.initial_class.clone() };
        let (x, y, width, height) = frame.map_or((0, 0, 0, 0), |r| (r.loc.x, r.loc.y, r.size.w, r.size.h));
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
            floating: self.is_floating_child(),
            fullscreen: self.fullscreen,
            blocked: false,
            auxiliary: false,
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

/// The picture of what is being dragged: a surface of the app the drag comes from.
#[derive(Debug, Clone)]
pub struct DragPicture {
    /// The surface that shows it.
    pub surface: WlSurface,
    /// Its top left corner relative to the pointer or finger: the app moves it with `wl_surface.offset`.
    pub offset: Point<i32, Logical>,
    /// The finger that drags and where it is; None for a drag with the pointer.
    pub finger: Option<(TouchSlot, Point<f64, Logical>)>,
}

/// Interactive pointer move or resize operation in progress on a managed window.
#[derive(Debug, Clone)]
pub struct WindowGrab {
    /// Address of the window being moved or resized.
    pub address: String,
    /// Move vs edge resize mode.
    pub mode: GrabMode,
    /// Pointer position in logical coordinates when the grab began.
    pub start_pointer: Point<f64, Logical>,
    /// Window origin in logical coordinates when the grab began.
    pub initial_loc: Point<i32, Logical>,
    /// Window size in logical coordinates when the grab began.
    pub initial_size: Size<i32, Logical>,
    /// Pointer delta already applied to the tiling tree during this grab.
    pub applied_delta: (i32, i32),
    /// When a `GrabMode::Move` began via `Shift`+drag on a shared border (`H245`), the adjacent sibling window.
    pub border_sibling: Option<String>,
    /// Pointer button code that started this grab (when known) so releasing a different button doesn't cancel it (`L1`).
    pub button: Option<u32>,
}

/// Interactive window grab kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrabMode {
    /// Dragging the window by its titlebar, `Super+LeftDrag`, or `Shift+LeftDrag` on a shared border.
    Move,
    /// Resizing the window from one or two edges (`xdg_toplevel::ResizeEdge`).
    Resize {
        /// Whether resizing from the top edge.
        top: bool,
        /// Whether resizing from the bottom edge.
        bottom: bool,
        /// Whether resizing from the left edge.
        left: bool,
        /// Whether resizing from the right edge.
        right: bool,
    },
    /// Dragging a shared split seam (or `+` junction) between adjacent tiled windows (`H245`).
    SplitResize {
        /// Workspace owning the dwindle split tree.
        workspace: String,
        /// Leaf whose right edge sits on the vertical divider, if resizing horizontally.
        h_leaf: Option<String>,
        /// Leaf whose bottom edge sits on the horizontal divider, if resizing vertically.
        v_leaf: Option<String>,
    },
}

/// Native compositor Game Mode and hardware VRR status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GameModeStatus {
    /// Whether native compositor Game Mode is enabled (VRR + Direct Scanout + idle inhibit).
    pub enabled: bool,
    /// Whether at least one bare-metal DRM output currently has hardware VRR enabled.
    pub vrr_active: bool,
}

/// Per-output metadata kept for every connected monitor (enabled or disabled).
#[derive(Debug, Clone)]
pub struct OutputMeta {
    /// Human-readable description (from EDID when available).
    pub description: String,
    /// Stable EDID identity for `monitors.json` persistence (empty for virtual outputs).
    pub edid_id: String,
    /// Every video mode offered by this output.
    pub available_modes: Vec<WireMode>,
    /// Whether mode requests must match `available_modes` (true on DRM hardware, false on virtual outputs).
    pub strict_modes: bool,
    /// Explicit logical position set by configuration (`None` = automatic left-to-right placement).
    pub custom_position: Option<Point<i32, Logical>>,
    /// Output connector this monitor mirrors, if any.
    pub mirror_of: Option<String>,
    /// User-configured scale saved while this output temporarily adopts an aspect-fit mirror scale.
    pub independent_scale: Option<f64>,
    /// Whether the user explicitly marked this monitor as the primary (main) display.
    pub preferred_primary: bool,
}

/// A connected output turned off at runtime: its `wl_output` global is withdrawn while it stays listed as
/// `enabled = false` so the user can turn it back on.
#[derive(Debug, Clone)]
pub struct DisabledOutput {
    /// Preserved Smithay output (holds its last mode, scale, transform, and physical properties).
    pub output: Output,
}

/// Hardware display change queued by IPC for the DRM backend loop to apply.
#[derive(Debug, Clone)]
pub enum DrmMonitorChange {
    /// Switch an active DRM connector to a new hardware mode.
    SetMode {
        /// Connector name.
        name: String,
        /// Target video mode.
        mode: WireMode,
    },
    /// Tear down the connector's CRTC so the display switches off.
    Disable {
        /// Connector name.
        name: String,
    },
    /// Re-light a previously disabled connector.
    Enable {
        /// Connector name.
        name: String,
    },
}

/// Logical size of `output` in compositor coordinates (after fractional scale and 90°/270° rotation).
#[must_use]
pub fn logical_output_size(output: &Output) -> Size<i32, Logical> {
    let mode = output.current_mode().unwrap_or(OutputMode { size: FALLBACK_OUTPUT_SIZE.into(), refresh: 60_000 });
    let scale = output.current_scale().fractional_scale().max(0.25);
    #[allow(clippy::cast_possible_truncation)] // logical output dimensions fit in i32
    let w = ((f64::from(mode.size.w) / scale).round() as i32).max(1);
    #[allow(clippy::cast_possible_truncation)] // logical output dimensions fit in i32
    let h = ((f64::from(mode.size.h) / scale).round() as i32).max(1);
    match output.current_transform() {
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => Size::from((h, w)),
        _ => Size::from((w, h)),
    }
}

/// Size in pixels of the picture on `output` as its user sees it: its mode, turned as the monitor is (`None`: off).
#[must_use]
pub fn upright_output_size(output: &Output) -> Option<Size<i32, Physical>> {
    output.current_mode().map(|mode| output.current_transform().transform_size(mode.size))
}

/// Convert a `wl_output` transform number (`0..=7`) to Smithay's [`Transform`].
#[must_use]
pub const fn transform_from_i64(value: i64) -> Option<Transform> {
    match value {
        0 => Some(Transform::Normal),
        1 => Some(Transform::_90),
        2 => Some(Transform::_180),
        3 => Some(Transform::_270),
        4 => Some(Transform::Flipped),
        5 => Some(Transform::Flipped90),
        6 => Some(Transform::Flipped180),
        7 => Some(Transform::Flipped270),
        _ => None,
    }
}

/// Convert Smithay's [`Transform`] to its `wl_output` transform number (`0..=7`).
#[must_use]
pub const fn transform_to_i64(transform: Transform) -> i64 {
    match transform {
        Transform::Normal => 0,
        Transform::_90 => 1,
        Transform::_180 => 2,
        Transform::_270 => 3,
        Transform::Flipped => 4,
        Transform::Flipped90 => 5,
        Transform::Flipped180 => 6,
        Transform::Flipped270 => 7,
    }
}

/// Whether two modes represent the same resolution and refresh rate (within 0.5 Hz).
fn modes_match(a: WireMode, b: Mode) -> bool {
    a.width == b.width && a.height == b.height && (a.refresh_hz - b.refresh_hz).abs() < 0.5
}

/// Convert a `Mode` to Smithay's `OutputMode` (millihertz).
fn output_mode_from_mode(mode: Mode) -> Option<OutputMode> {
    let w = i32::try_from(mode.width).ok()?;
    let h = i32::try_from(mode.height).ok()?;
    #[allow(clippy::cast_possible_truncation)] // refresh rates in mHz fit comfortably in i32
    let refresh = (mode.refresh_hz * 1000.0).round() as i32;
    Some(OutputMode { size: (w, h).into(), refresh: refresh.max(1) })
}

/// Create the primary seat (`seat-0`) with keyboard, pointer and touch capabilities.
fn init_seat(
    display_handle: &DisplayHandle,
    prefs: &crate::input_prefs::InputPreferences,
) -> (SeatState<NeoDeskComp>, Seat<NeoDeskComp>) {
    let mut seat_state = SeatState::new();
    let mut seat = seat_state.new_wl_seat(display_handle, "seat-0");
    let xkb = smithay::input::keyboard::XkbConfig {
        layout: &prefs.kb_layout,
        options: (!prefs.kb_options.is_empty()).then(|| prefs.kb_options.clone()),
        ..Default::default()
    };
    let _ = seat.add_keyboard(xkb, prefs.repeat_delay, prefs.repeat_rate);
    seat.add_pointer();
    seat.add_touch();
    (seat_state, seat)
}

/// Load `$XDG_STATE_HOME/neodesk/monitors.json` and return `(path, store)`, logging any parse error.
fn load_monitor_store() -> (PathBuf, MonitorStore) {
    let path = paths::resolve().map_or_else(|_| PathBuf::from(paths::MONITORS_FILE_NAME), |dirs| dirs.monitors_file());
    let store = match MonitorStore::load(&path) {
        Ok(store) => store,
        Err(err) => {
            crate::log_line(&format!("monitor store ignored: {err}"));
            MonitorStore::default()
        }
    };
    (path, store)
}

/// Push `scale` to `wp_fractional_scale_v1` across `root` and every subsurface beneath it.
pub(crate) fn set_tree_fractional_scale(root: &WlSurface, scale: f64) {
    with_surface_tree_downward(
        root,
        (),
        |_, _, ()| TraversalAction::DoChildren(()),
        |_, states, ()| {
            smithay::wayland::fractional_scale::with_fractional_scale(states, |fs| {
                fs.set_preferred_scale(scale);
            });
        },
        |_, _, ()| true,
    );
}

/// Tracks repeated identical `HiDPI` `X11` `ConfigureRequest` sizes so odd physical pixel clamps
/// that round half-up in Smithay's `client_scale` never enter a 1 px configure ping-pong loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct X11CfgRepeat {
    pub win_id: u32,
    pub size: Size<i32, Logical>,
    pub w_changed: bool,
    pub h_changed: bool,
    pub count: u8,
}

/// Complete live state of `neodesk-comp`.
#[allow(clippy::struct_excessive_bools)] // top-level compositor state flags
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
    /// The open menus of apps: popups with a grab, the newest last.
    pub menus: Vec<PopupKind>,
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
    /// Surfaces currently holding one or more `zwp_idle_inhibitor_v1` objects (refcounted per surface).
    pub idle_inhibitors: Vec<(WlSurface, usize)>,
    /// Last broadcast snapshot of visible compositor-side idle inhibitors so change events fire only on real changes.
    last_wire_idle_inhibitors: Vec<WireIdleInhibitor>,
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
    /// Queued IPC offscreen PNG captures (`CaptureWindow` / `CaptureWorkspace`) awaiting next render pass.
    pub(crate) pending_file_captures: Vec<crate::capture_render::PendingFileCapture>,
    /// Theme-matched frosted-glass tint & zero-idle-CPU cubic ease-out animation controller.
    pub effects: EffectsState,
    /// Monotonic counter identifying each window geometry transition for GPU snapshot caching (`H190`).
    pub transition_generation: u64,
    /// `wp-cursor-shape-v1` `HiDPI` cursor shape state.
    pub cursor_shape_state: CursorShapeManagerState,
    /// `xdg-activation-v1` launch focus activation state.
    pub xdg_activation_state: XdgActivationState,
    /// `xdg-dialog-v1` modal dialog protocol state (`GTK 4`, `Qt 6`, portal file pickers).
    pub xdg_dialog_state: XdgDialogState,
    /// Non-active workspaces currently requesting user attention (flashed in `neodesk-bar`).
    pub urgent_workspaces: HashSet<String>,
    /// The monitors whose bar and dock a fullscreen window covers, as the desktop was told last.
    pub(crate) told_covered_panels: BTreeSet<String>,
    /// Whether physical `Shift` is currently held (broadcast to `neodesk-bar` for hover+Shift menu swap).
    pub shift_held: bool,
    /// `wp-presentation-time` frame pacing feedback state.
    pub presentation_state: PresentationState,
    /// `zwp-linux-dmabuf-v1` zero-copy GPU buffer state.
    pub dmabuf_state: DmabufState,
    /// Active `DmabufGlobal` once a GPU renderer advertises its supported formats.
    pub dmabuf_global: Option<DmabufGlobal>,
    /// `wp_linux_drm_syncobj_v1` explicit GPU synchronization state for Vulkan / DXVK / EGL clients.
    pub drm_syncobj_state: Option<DrmSyncobjState>,
    /// `wp_fifo_v1` modern Vulkan / DXVK / Mesa `VSync` frame-pacing barrier manager.
    pub fifo_manager_state: FifoManagerState,
    /// `wp_commit_timing_v1` presentation-timestamp commit scheduling manager.
    pub commit_timing_manager_state: CommitTimingManagerState,
    /// `zwp_tablet_manager_v2` graphics tablet (pen pressure, tilt, eraser, barrel buttons) manager.
    pub tablet_manager_state: TabletManagerState,
    /// `zwp_xwayland_keyboard_grab_manager_v1` `XWayland` game / VM / remote-desktop keyboard grab manager.
    pub xwayland_keyboard_grab_state: XWaylandKeyboardGrabState,
    /// `zxdg_exporter_v2` / `zxdg_importer_v2` cross-process portal modal dialog parenting state.
    pub xdg_foreign_state: XdgForeignState,
    /// `xdg_toplevel_tag_v1` window role / session tag manager.
    pub xdg_toplevel_tag_state: XdgToplevelTagManager,
    /// `xdg_system_bell_v1` system bell / attention alert manager.
    pub xdg_system_bell_state: XdgSystemBellState,
    /// `wp_security_context_manager_v1` sandboxed client isolation manager (Flatpak / Bubblewrap).
    pub security_context_state: SecurityContextState,
    /// `zwp_input_method_manager_v2` native CJK / IME engine manager (Fcitx5 / `IBus`).
    pub input_method_state: InputMethodManagerState,
    /// Active input-method candidate popup surfaces tracked for redraws.
    pub input_method_popups: Vec<InputMethodPopupSurface>,
    /// `wp_drm_lease_device_v1` direct-mode VR headset lease managers keyed by primary `DrmNode`.
    pub drm_lease_states: HashMap<DrmNode, DrmLeaseState>,
    /// Active DRM leases currently granted to VR runtimes (`SteamVR` / Monado / `WiVRn`), keyed by `DrmNode`.
    pub active_drm_leases: HashMap<DrmNode, Vec<DrmLease>>,
    /// Backend callback invoked when a client submits a `wp_drm_lease_request_v1` on bare-metal DRM.
    #[allow(clippy::type_complexity)]
    pub drm_lease_request_fn:
        Option<Box<dyn FnMut(DrmNode, DrmLeaseRequest) -> Result<DrmLeaseBuilder, LeaseRejected>>>,
    /// `ext-foreign-toplevel-list-v1` window list broadcast state.
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    /// `xwayland-shell-v1` rootless `XWayland` surface association state.
    pub xwayland_shell_state: XWaylandShellState,
    /// Active `X11Wm` instance once rootless `XWayland` reports ready.
    pub xwm: Option<X11Wm>,
    /// Wayland client handle for rootless `XWayland` so we can synchronize its native `HiDPI` `client_scale`.
    pub xwayland_client: Option<smithay::reexports::wayland_server::Client>,
    /// Active `XWayland` `DISPLAY` string (e.g. `":0"`), exported to spawned clients when running.
    pub xwayland_display: Option<String>,
    /// Tells X11 apps when a native window is active.
    pub x11_active: Option<crate::x11_active::ActiveForX11>,
    /// Tracks repeated identical `HiDPI` `X11` `ConfigureRequest` sizes.
    pub(crate) x11_cfg_repeat: Option<X11CfgRepeat>,
    /// Native compositor Game Mode and hardware VRR state.
    pub game_mode: GameModeStatus,
    /// Window gaps from `[compositor]` in the config file.
    pub gaps: crate::layout::Gaps,
    /// Configured cursor theme name (empty: the system cursor theme).
    pub cursor_theme: String,
    /// Configured cursor size in pixels.
    pub cursor_size: i64,
    /// Monotonic counter incremented when live `ReloadConfig` changes cursor preferences.
    pub cursor_generation: u64,
    /// Live pointer, touchpad, and keyboard preferences loaded from Settings.
    pub input_prefs: crate::input_prefs::InputPreferences,
    /// Monotonic counter incremented whenever live `ReloadConfig` updates [`Self::input_prefs`].
    pub input_generation: u64,
    /// Active 120 Hz mouse-wheel smooth-scroll interpolator (`H235`).
    pub smooth_scroller: crate::smooth_scroll::SmoothScroller,
    /// Native Sticky / Slow / Bounce Keys accessibility filter (`H260`).
    pub a11y_keys: crate::a11y_keys::KeyboardA11yFilter,
    /// `wl_output` + `xdg-output` state.
    pub output_manager_state: OutputManagerState,
    /// `wp-viewporter` state.
    pub viewporter_state: ViewporterState,
    /// `wl_fixes`: graphics drivers and toolkits give their list of protocols back after every look at it; without this
    /// it stays here until the program ends.
    pub fixes_state: FixesState,
    /// `wp-single-pixel-buffer-v1` state.
    pub single_pixel_buffer_state: SinglePixelBufferState,
    /// `ext_background_effect_manager_v1` global (frosted-glass blur behind panels).
    pub background_effect_global: GlobalId,
    /// Input seat manager.
    pub seat_state: SeatState<Self>,
    /// Primary seat (`seat-0`).
    pub seat: Seat<Self>,
    /// Active outputs in layout order.
    pub outputs: Vec<Output>,
    /// Per-connector metadata for every connected output (enabled or disabled).
    pub output_meta: HashMap<String, OutputMeta>,
    /// Connected outputs currently turned off at runtime (withdrawn from `wl_output` and layout).
    pub disabled_outputs: HashMap<String, DisabledOutput>,
    /// Path to `$XDG_STATE_HOME/neodesk/monitors.json`.
    pub monitors_store_path: PathBuf,
    /// Persisted per-monitor configurations keyed by connector + EDID identity.
    pub monitor_store: MonitorStore,
    /// Hardware display changes queued by IPC for the DRM backend loop.
    pub pending_drm_monitor_changes: Vec<DrmMonitorChange>,
    /// Per-output DRM `VBlank` phase for lockstep-free mailbox explicit sync (`#521`).
    pub output_vblank_phase: HashMap<String, OutputVblankPhase>,
    /// Each workspace's dwindle tiling tree (see [`crate::layout`]).
    pub dwindle: HashMap<String, Option<crate::layout::Node>>,
    /// The advertised `wl_output` global of each active output, withdrawn when the output goes away.
    pub output_globals: HashMap<String, GlobalId>,
    /// Managed windows across all workspaces (including minimised windows).
    pub windows: Vec<ManagedWindow>,
    /// The workspace the focused output shows (`"1"`..`"9"` or named): new windows open on it and workspace keys
    /// act on it.
    pub active_workspace: String,
    /// The workspace each output in the layout shows, by output name: every monitor is its own workspace.
    pub output_workspaces: HashMap<String, String>,
    /// The focused output: the one last clicked or touched, or the one showing the window that took focus.
    pub focused_output_name: Option<String>,
    /// Touch devices by device id, with what they report about their panels (see [`crate::touch`]).
    pub touch_devices: HashMap<String, crate::touch::TouchDevice>,
    /// The touch slots (fingers) currently down.
    pub touch_slots: HashSet<TouchSlot>,
    /// Recogniser for touchscreen edge swipes, 3-finger swipes, 2-finger pinch, and long-press right-click.
    pub touch_gestures: crate::touch::TouchGestureTracker,
    /// Active 3-finger touchpad swipe accumulator `(fingers, dx, dy)`.
    pub touchpad_swipe: Option<(u32, f64, f64)>,
    /// True when the most recent user input came from a touchscreen (gates automatic touch OSK show).
    pub last_input_was_touch: bool,
    /// When the user last clicked or tapped, or pressed a key outside of the windows. `None` once they type in a window.
    pub asked_at: Option<Instant>,
    /// The user's keymap, while a virtual keyboard types with another one.
    pub own_keymap: Option<crate::virtual_keyboard::OwnKeymap>,
    /// True while `neodesk-comp` automatically raised the On-Screen Keyboard for a touch text-input.
    pub osk_auto_shown: bool,
    /// Next numeric window ID.
    next_window_id: u64,
    /// Next focus rank counter.
    next_focus_rank: u64,
    /// The windows `Alt+Tab` goes through while `Alt` is down (`None`: not switching).
    pub switching: Option<crate::switching::Switching>,
    /// Keys that are down and that no app was told about (a shortcut's): it is not told when they are let go either.
    kept_keys: HashSet<Keycode>,
    /// Keys that programs hold down with `inject_key`, and which program (`#425`).
    injected_keys: HashMap<Keycode, Pid>,
    /// Keys pressed after the window switcher was told to choose: they go to the window it switches to.
    pub(crate) waiting_keys: Vec<crate::switching::WaitingKey>,
    /// Atomic session lock state — stays `Locked` even if the lock client disconnects abnormally.
    pub lock_status: SessionLockState,
    /// Lock surfaces mapped per output while locked.
    pub lock_surfaces: HashMap<String, LockSurface>,
    /// No screen is lit: programs turned them all off. Monitors that come back from their own sleep stay off too.
    pub(crate) screens_asleep: bool,
    /// What is held down and only woke the screens: no app is told about it, nor when it is let go.
    pub(crate) woke_with: HashSet<crate::screens_off::Held>,
    /// Current pointer position in logical output coordinates.
    pub pointer_location: Point<f64, Logical>,
    /// What was under the pointer at the last frame.
    pub(crate) hovered: crate::hover::Hovered,
    /// A pen is close to its tablet, and the pointer follows it.
    pub(crate) pen_is_near: bool,
    /// Current cursor image requested by the focused client (or default named arrow).
    pub cursor_status: CursorImageStatus,
    /// Compositor cursor override while hovering or dragging a shared tiled window border (`H245`).
    pub border_cursor_override: Option<CursorIcon>,
    /// Active interactive pointer window move/resize grab, if any.
    pub active_grab: Option<WindowGrab>,
    /// What an app's data is being dragged with (`None`: nothing is dragged).
    pub dragging: Option<GrabType>,
    /// The picture of what is being dragged, if the app gave one.
    pub drag_picture: Option<DragPicture>,
    /// `app_id`s registered as drop-down overlay (scratchpad) windows by a `@scratchpad` shortcut.
    pub scratchpad_apps: HashSet<String>,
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
    #[allow(clippy::too_many_lines)] // full protocol registration struct initializer
    pub fn new(
        display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, Self>,
        loop_signal: LoopSignal,
        wayland_socket_name: String,
        ipc_socket_path: PathBuf,
        events_socket_path: PathBuf,
    ) -> Self {
        // Register core Wayland globals and `wl_data_device_manager` BEFORE data-control
        // extensions and `wl_seat`. Clients such as `winewayland` bind `wl_data_device_manager`
        // and `zwlr_data_control_manager_v1` in registry order; if `zwlr_data_control_manager_v1`
        // and `wl_seat` arrive before `wl_data_device_manager`, a client that binds and destroys a
        // tentative `zwlr_data_control_device_v1` before the initial roundtrip causes
        // `libwayland-client` to discard server-allocated `data_offer` ID `0xff000000` and abort
        // on `0xff000001` whenever a clipboard selection is active.
        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, vec![]);
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&display_handle);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&display_handle);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&display_handle);
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&display_handle);
        let unsandboxed = |client: &smithay::reexports::wayland_server::Client| {
            client.get_data::<ClientState>().is_none_or(|d| !d.is_sandboxed())
        };
        let ext_data_control_state =
            ExtDataControlState::new::<Self, _>(&display_handle, Some(&primary_selection_state), unsandboxed);
        let wlr_data_control_state =
            WlrDataControlState::new::<Self, _>(&display_handle, Some(&primary_selection_state), unsandboxed);

        let input_prefs = crate::input_prefs::InputPreferences::load_or_default();
        let (seat_state, seat) = init_seat(&display_handle, &input_prefs);

        let shortcuts_path = paths::resolve()
            .map_or_else(|_| PathBuf::from(neodesk_core::shortcuts::FILE_NAME), |dirs| ShortcutSet::path(&dirs));
        let shortcuts = ShortcutSet::load_or_default(&shortcuts_path).unwrap_or_default();
        let (monitors_store_path, monitor_store) = load_monitor_store();
        let cfg = paths::resolve().ok().and_then(|dirs| config::load(&dirs.config_file()).ok()).unwrap_or_default();
        let gaps = crate::layout::Gaps::from_config(&cfg);
        let cursor_theme = cfg.compositor.cursor_theme.clone();
        let cursor_size = cfg.compositor.cursor_size;
        let game_mode_enabled = cfg.compositor.game_mode;

        Self {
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
            session_lock_state: SessionLockManagerState::new::<Self, _>(&display_handle, unsandboxed),
            idle_notifier_state: IdleNotifierState::new(&display_handle, loop_handle.clone()),
            idle_inhibit_state: IdleInhibitManagerState::new::<Self>(&display_handle),
            idle_inhibitors: Vec::new(),
            last_wire_idle_inhibitors: Vec::new(),
            text_input_state: TextInputManagerState::new::<Self>(&display_handle),
            virtual_keyboard_state: VirtualKeyboardManagerState::new::<Self, _>(&display_handle, unsandboxed),
            pointer_constraints_state: PointerConstraintsState::new::<Self>(&display_handle),
            relative_pointer_state: RelativePointerManagerState::new::<Self>(&display_handle),
            pointer_gestures_state: PointerGesturesState::new::<Self>(&display_handle),
            keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState::new::<Self>(&display_handle),
            content_type_state: ContentTypeState::new::<Self>(&display_handle),
            alpha_modifier_state: AlphaModifierState::new::<Self>(&display_handle),
            protocols: ProtocolState::register(&display_handle),
            pending_file_captures: Vec::new(),
            effects: EffectsState::load_or_default(),
            transition_generation: 0,
            cursor_shape_state: CursorShapeManagerState::new::<Self>(&display_handle),
            xdg_activation_state: XdgActivationState::new::<Self>(&display_handle),
            xdg_dialog_state: XdgDialogState::new::<Self>(&display_handle),
            urgent_workspaces: HashSet::new(),
            told_covered_panels: BTreeSet::new(),
            shift_held: false,
            presentation_state: PresentationState::new::<Self>(&display_handle, 1),
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            drm_syncobj_state: None,
            fifo_manager_state: FifoManagerState::new::<Self>(&display_handle),
            commit_timing_manager_state: CommitTimingManagerState::new::<Self>(&display_handle),
            tablet_manager_state: TabletManagerState::new::<Self>(&display_handle),
            xwayland_keyboard_grab_state: XWaylandKeyboardGrabState::new::<Self>(&display_handle),
            xdg_foreign_state: XdgForeignState::new::<Self>(&display_handle),
            xdg_toplevel_tag_state: XdgToplevelTagManager::new::<Self>(&display_handle),
            xdg_system_bell_state: XdgSystemBellState::new::<Self>(&display_handle),
            security_context_state: SecurityContextState::new::<Self, _>(&display_handle, unsandboxed),
            input_method_state: InputMethodManagerState::new::<Self, _>(&display_handle, unsandboxed),
            input_method_popups: Vec::new(),
            drm_lease_states: HashMap::new(),
            active_drm_leases: HashMap::new(),
            drm_lease_request_fn: None,
            foreign_toplevel_list_state: ForeignToplevelListState::new::<Self>(&display_handle),
            xwayland_shell_state: XWaylandShellState::new::<Self>(&display_handle),
            xwm: None,
            xwayland_client: None,
            xwayland_display: None,
            x11_active: None,
            x11_cfg_repeat: None,
            game_mode: GameModeStatus { enabled: game_mode_enabled, vrr_active: false },
            gaps,
            cursor_theme,
            cursor_size,
            cursor_generation: 0,
            input_prefs,
            input_generation: 0,
            smooth_scroller: crate::smooth_scroll::SmoothScroller::new(),
            a11y_keys: crate::a11y_keys::KeyboardA11yFilter::default(),
            output_manager_state: OutputManagerState::new_with_xdg_output::<Self>(&display_handle),
            viewporter_state: ViewporterState::new::<Self>(&display_handle),
            fixes_state: FixesState::new::<Self>(&display_handle),
            single_pixel_buffer_state: SinglePixelBufferState::new::<Self>(&display_handle),
            background_effect_global: crate::blur::register(&display_handle),
            display_handle,
            loop_handle,
            loop_signal,
            start_time: Instant::now(),
            space: Space::default(),
            popups: PopupManager::default(),
            menus: Vec::new(),
            seat_state,
            seat,
            outputs: Vec::new(),
            output_meta: HashMap::new(),
            disabled_outputs: HashMap::new(),
            monitors_store_path,
            monitor_store,
            pending_drm_monitor_changes: Vec::new(),
            output_vblank_phase: HashMap::new(),
            dwindle: HashMap::new(),
            output_globals: HashMap::new(),
            windows: Vec::new(),
            active_workspace: DEFAULT_WORKSPACE.to_owned(),
            output_workspaces: HashMap::new(),
            focused_output_name: None,
            touch_devices: HashMap::new(),
            touch_slots: HashSet::new(),
            touch_gestures: crate::touch::TouchGestureTracker::default(),
            touchpad_swipe: None,
            last_input_was_touch: false,
            asked_at: None,
            own_keymap: None,
            osk_auto_shown: false,
            next_window_id: 1,
            next_focus_rank: 1,
            switching: None,
            kept_keys: HashSet::new(),
            injected_keys: HashMap::new(),
            waiting_keys: Vec::new(),
            lock_status: SessionLockState::Unlocked,
            lock_surfaces: HashMap::new(),
            screens_asleep: false,
            woke_with: HashSet::new(),
            pointer_location: Point::from((0.0, 0.0)),
            hovered: None,
            pen_is_near: false,
            cursor_status: CursorImageStatus::default_named(),
            border_cursor_override: None,
            active_grab: None,
            dragging: None,
            drag_picture: None,
            scratchpad_apps: HashSet::new(),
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
        self.add_output_with_phys(name, description, width, height, refresh_mhz, scale, (0, 0))
    }

    /// Register an output including its EDID physical panel dimensions in millimeters (`(w_mm, h_mm)`).
    #[allow(clippy::too_many_arguments)]
    pub fn add_output_with_phys(
        &mut self,
        name: &str,
        description: &str,
        width: i32,
        height: i32,
        refresh_mhz: i32,
        scale: f64,
        phys_mm: (i32, i32),
    ) -> Output {
        let output = Self::new_output_object(name, description, width, height, refresh_mhz, scale, phys_mm);
        self.register_output(&output);
        output
    }

    /// Build an [`Output`] with its mode, scale and physical size, WITHOUT advertising it to clients: a display is
    /// only announced once its modeset has succeeded ([`Self::register_output`]), so a connector that cannot be lit
    /// never appears to apps as a phantom monitor.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new_output_object(
        name: &str,
        description: &str,
        width: i32,
        height: i32,
        refresh_mhz: i32,
        scale: f64,
        phys_mm: (i32, i32),
    ) -> Output {
        let output = Output::new(
            name.to_owned(),
            PhysicalProperties {
                size: phys_mm.into(),
                subpixel: Subpixel::Unknown,
                make: "NeoDesk".to_owned(),
                model: description.to_owned(),
                serial_number: String::new(),
            },
        );
        let mode = OutputMode { size: (width, height).into(), refresh: refresh_mhz };
        let scale_val = if scale > 0.0 { Scale::Fractional(scale) } else { Scale::Integer(1) };
        output.change_current_state(Some(mode), Some(Transform::Normal), Some(scale_val), Some((0, 0).into()));
        output.set_preferred(mode);
        output
    }

    /// Advertise `output`'s `wl_output` global, add it to the layout and notify output-management clients.
    pub fn register_output(&mut self, output: &Output) {
        let mode = output.current_mode().unwrap_or(OutputMode { size: FALLBACK_OUTPUT_SIZE.into(), refresh: 60_000 });
        let wire_mode = WireMode {
            width: i64::from(mode.size.w),
            height: i64::from(mode.size.h),
            refresh_hz: f64::from(mode.refresh) / 1000.0,
        };
        let meta = OutputMeta {
            description: output.description(),
            edid_id: String::new(),
            available_modes: vec![wire_mode],
            strict_modes: false,
            custom_position: None,
            mirror_of: None,
            independent_scale: None,
            preferred_primary: false,
        };
        self.register_output_with_meta(output, meta);
    }

    /// Advertise `output` with full connector metadata, applying any persisted configuration from `monitors.json`.
    pub fn register_output_with_meta(&mut self, output: &Output, mut meta: OutputMeta) {
        let name = output.name();
        if self.outputs.iter().any(|o| o.name() == name) {
            let _ = self.detach_output(&name); // a stale entry of the same connector never stays next to the new one
        }
        self.disabled_outputs.remove(&name);

        if let Some(saved) = self.monitor_store.find(&name, &meta.edid_id).cloned() {
            self.apply_saved_properties(output, &mut meta, &saved.config);
            if !saved.config.enabled && !self.outputs.is_empty() {
                self.output_meta.insert(name.clone(), meta);
                self.disabled_outputs.insert(name.clone(), DisabledOutput { output: output.clone() });
                self.protocols.output_power_on.insert(name, false);
                return;
            }
        }

        let is_mirrored = meta.mirror_of.as_deref().is_some_and(|src| {
            src != name && self.outputs.iter().any(|o| o.name() == src) && self.resolve_mirror_root(src, &name).is_ok()
        });
        if is_mirrored
            && let Some(src) = meta.mirror_of.as_deref()
            && let Ok(root) = self.resolve_mirror_root(src, &name)
        {
            meta.mirror_of = Some(root);
            meta.preferred_primary = false;
        } else {
            meta.mirror_of = None;
        }

        let was_empty = self.outputs.is_empty();
        self.output_meta.insert(name.clone(), meta);
        let global = output.create_global::<Self>(&self.display_handle);
        self.output_globals.insert(name.clone(), global);
        self.protocols.output_power_on.insert(name.clone(), !self.screens_asleep);
        self.outputs.push(output.clone());
        self.relayout_outputs();
        if was_empty && let Some(geo) = self.space.output_geometry(output) {
            self.pointer_location = Point::from((
                f64::from(geo.loc.x) + f64::from(geo.size.w) * 0.5,
                f64::from(geo.loc.y) + f64::from(geo.size.h) * 0.5,
            ));
        }
        if !is_mirrored {
            self.output_joined(&name);
        }
        self.sync_output_scales();
        self.protocols.notify_outputs_changed(&self.outputs);
        self.needs_redraw = true;
    }

    /// Record a connected output that starts disabled (its saved config had `enabled = false` while another output
    /// is already active): no `wl_output` global is created, but Settings still sees it as off and can enable it.
    pub fn register_disabled_output(&mut self, output: &Output, meta: OutputMeta) {
        let name = output.name();
        self.output_meta.insert(name.clone(), meta);
        self.disabled_outputs.insert(name.clone(), DisabledOutput { output: output.clone() });
        self.protocols.output_power_on.insert(name, false);
    }

    fn apply_saved_properties(&mut self, output: &Output, meta: &mut OutputMeta, cfg: &MonitorConfig) {
        let mode = cfg.mode.and_then(|wanted| {
            let offered = !meta.strict_modes || meta.available_modes.iter().any(|m| modes_match(*m, wanted));
            if offered {
                let wire = WireMode::from(wanted);
                if !meta.strict_modes && !meta.available_modes.iter().any(|m| modes_match(*m, wanted)) {
                    meta.available_modes.push(wire);
                }
                output_mode_from_mode(wanted)
            } else {
                None
            }
        });
        let transform = cfg.transform.and_then(transform_from_i64);
        let scale = cfg.scale.map(Scale::Fractional);
        if mode.is_some() || transform.is_some() || scale.is_some() {
            output.change_current_state(mode, transform, scale, None);
        }
        if let Some((x, y)) = cfg.position
            && let (Ok(ix), Ok(iy)) = (i32::try_from(x), i32::try_from(y))
        {
            meta.custom_position = Some(Point::from((ix, iy)));
        }
        if let Some(vrr) = cfg.vrr {
            self.protocols.output_vrr.insert(output.name(), vrr);
        }
        if let Some(primary) = cfg.primary {
            meta.preferred_primary = primary;
        }
        if let Some(mirror) = cfg.mirror_of.as_ref().filter(|m| !m.is_empty()) {
            meta.mirror_of = Some(mirror.clone());
        }
    }

    /// Whether active output `name` currently mirrors another display.
    #[must_use]
    pub fn is_mirrored(&self, name: &str) -> bool {
        self.output_meta.get(name).and_then(|m| m.mirror_of.as_ref()).is_some()
    }

    /// Return the active source [`Output`] that `name` mirrors, if any.
    #[must_use]
    pub fn mirror_source_output(&self, name: &str) -> Option<Output> {
        let src_name = self.output_meta.get(name)?.mirror_of.as_deref()?;
        self.outputs.iter().find(|o| o.name() == src_name).cloned()
    }

    /// Resolve `(source_output, logical_geometry, render_scale)` for `output`:
    /// - Independent output: `(output, space_geometry, output.current_scale())`.
    /// - Mirrored output: `(mirror_source, source_geometry, fit_scale)` uniformly scaled to fit `output`'s physical mode.
    #[must_use]
    pub fn render_target_for_output(&self, output: &Output) -> (Output, Rectangle<i32, Logical>, f64) {
        if let Some(src) = self.mirror_source_output(&output.name())
            && let Some(src_geo) = self.space.output_geometry(&src)
        {
            let phys = upright_output_size(output).unwrap_or_else(|| Size::from(FALLBACK_OUTPUT_SIZE));
            let sx = f64::from(phys.w.max(1)) / f64::from(src_geo.size.w.max(1));
            let sy = f64::from(phys.h.max(1)) / f64::from(src_geo.size.h.max(1));
            return (src, src_geo, sx.min(sy).max(0.25));
        }
        let scale = output.current_scale().fractional_scale();
        let geo =
            self.space.output_geometry(output).unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
        (output.clone(), geo, scale)
    }

    /// Effective `(render_scale, physical_viewport_offset)` for an output with screen magnification applied.
    ///
    /// Returns `(base_scale, (0, 0))` when magnification is disabled (`<= 1.0`) or while locked.
    #[must_use]
    pub fn magnifier_transform(
        &self,
        out_geo: Rectangle<i32, Logical>,
        base_scale: f64,
    ) -> (f64, Point<i32, Physical>) {
        compute_magnifier_transform(
            self.input_prefs.magnifier_zoom,
            self.is_locked(),
            out_geo,
            base_scale,
            self.pointer_location,
        )
    }

    /// Resolve a requested mirror target `target` for output `for_output` down to its root non-mirrored active
    /// source, rejecting self-mirroring, disabled/unknown targets, and cycles.
    fn resolve_mirror_root(&self, target: &str, for_output: &str) -> Result<String, String> {
        if target == for_output {
            return Err(format!("{for_output} cannot mirror itself"));
        }
        let mut current = target.to_owned();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(for_output.to_owned());
        for _ in 0..16 {
            if !self.outputs.iter().any(|o| o.name() == current) {
                if self.disabled_outputs.contains_key(&current) {
                    return Err(format!("mirror source '{current}' is disabled"));
                }
                return Err(format!("unknown mirror source '{current}'"));
            }
            if !visited.insert(current.clone()) {
                return Err(format!("circular display mirroring involving '{current}' is not allowed"));
            }
            match self.output_meta.get(&current).and_then(|m| m.mirror_of.as_deref()) {
                Some(parent) => parent.clone_into(&mut current),
                None => return Ok(current),
            }
        }
        Err("mirror chain is too deep or cyclic".to_owned())
    }

    /// Promote any active output that was mirroring `source` back to an independent workspace display.
    fn promote_mirrors_of(&mut self, source: &str) {
        let promoted: Vec<String> = self
            .outputs
            .iter()
            .map(Output::name)
            .filter(|n| self.output_meta.get(n).and_then(|m| m.mirror_of.as_deref()) == Some(source))
            .collect();
        for mirror_name in promoted {
            if let Some(meta) = self.output_meta.get_mut(&mirror_name) {
                meta.mirror_of = None;
            }
            self.output_joined(&mirror_name);
        }
    }

    /// Withdraw an active output from Wayland (`wl_output` global, layer surfaces, space, workspace ownership) and
    /// return it. Used both by physical hot-unplug ([`Self::remove_output`]) and runtime disable
    /// ([`Self::configure_monitor`]).
    fn detach_output(&mut self, name: &str) -> Option<Output> {
        let pos = self.outputs.iter().position(|o| o.name() == name)?;
        let output = self.outputs.remove(pos);
        let orphaned: Vec<smithay::desktop::LayerSurface> = {
            let map = layer_map_for_output(&output);
            map.layers().cloned().collect()
        };
        for layer in orphaned {
            layer_map_for_output(&output).unmap_layer(&layer);
            layer.layer_surface().send_close();
        }
        if let Some(global) = self.output_globals.remove(name) {
            self.display_handle.disable_global::<Self>(global.clone());
            let mut deferred = Some(global);
            let _ =
                self.loop_handle.insert_source(Timer::from_duration(GLOBAL_REMOVAL_GRACE), move |_, &mut (), state| {
                    if let Some(id) = deferred.take() {
                        state.display_handle.remove_global::<Self>(id);
                    }
                    TimeoutAction::Drop
                });
        }
        self.protocols.output_removed(name);
        self.space.unmap_output(&output);
        self.lock_surfaces.remove(name);
        self.output_left(name);
        self.promote_mirrors_of(name);
        self.relayout_outputs();
        self.protocols.notify_outputs_changed(&self.outputs);
        self.relayout_workspace();
        self.sync_idle_inhibitors();
        self.needs_redraw = true;
        Some(output)
    }

    /// Remove a disconnected output (e.g. HDMI/USB-C monitor hot-unplug): withdraw its `wl_output` global, close
    /// the layer surfaces that lived on it (their clients recreate them on a remaining output) and reflow.
    pub fn remove_output(&mut self, name: &str) -> bool {
        let detached = self.detach_output(name).is_some();
        let was_disabled = self.disabled_outputs.remove(name).is_some();
        self.output_meta.remove(name);
        detached || was_disabled
    }

    /// Lay out all active independent outputs in logical space: outputs with an explicit position keep it; outputs
    /// without one flow left-to-right without overlapping already-placed outputs. Mirrored outputs stay unmapped from
    /// logical desktop space and track their source output's origin so pointer coordinates never drift into duplicates.
    pub fn relayout_outputs(&mut self) {
        let mut placed: Vec<Rectangle<i32, Logical>> = Vec::new();
        for output in &self.outputs {
            let name = output.name();
            if self.is_mirrored(&name) {
                self.space.unmap_output(output);
                continue;
            }
            let size = logical_output_size(output);
            if let Some(pos) = self.output_meta.get(&name).and_then(|m| m.custom_position) {
                output.change_current_state(None, None, None, Some(pos));
                self.space.map_output(output, pos);
                placed.push(Rectangle::new(pos, size));
            }
        }
        let mut cursor_x = 0_i32;
        for output in &self.outputs {
            let name = output.name();
            if !self.is_mirrored(&name)
                && let Some(saved) = self.output_meta.get_mut(&name).and_then(|m| m.independent_scale.take())
            {
                output.change_current_state(None, None, Some(Scale::Fractional(saved)), None);
            }
        }
        for output in &self.outputs {
            let name = output.name();
            if self.is_mirrored(&name) || self.output_meta.get(&name).and_then(|m| m.custom_position).is_some() {
                continue;
            }
            let size = logical_output_size(output);
            loop {
                let candidate = Rectangle::new(Point::from((cursor_x, 0)), size);
                if let Some(blocker) = placed.iter().find(|r| r.overlaps(candidate)) {
                    cursor_x = blocker.loc.x.saturating_add(blocker.size.w);
                } else {
                    break;
                }
            }
            let pos = Point::from((cursor_x, 0));
            output.change_current_state(None, None, None, Some(pos));
            self.space.map_output(output, pos);
            placed.push(Rectangle::new(pos, size));
            cursor_x = cursor_x.saturating_add(size.w);
        }
        for output in &self.outputs {
            let name = output.name();
            if let Some(src) = self.mirror_source_output(&name) {
                if let Some(meta) = self.output_meta.get_mut(&name)
                    && meta.independent_scale.is_none()
                {
                    meta.independent_scale = Some(output.current_scale().fractional_scale());
                }
                let (_, _, fit_scale) = self.render_target_for_output(output);
                output.change_current_state(
                    None,
                    None,
                    Some(Scale::Fractional(fit_scale)),
                    Some(src.current_location()),
                );
            }
        }
        self.arrange_layers();
        self.sync_xwayland_client_scale();
    }

    /// Fit the bar, the wallpaper and the other layer surfaces to their monitors, after a monitor has got another
    /// size, scale or rotation. They would keep their old size until one of them drew something.
    pub(crate) fn arrange_layers(&self) {
        for output in &self.outputs {
            layer_map_for_output(output).arrange();
        }
    }

    /// Synchronize rootless `XWayland`'s native `HiDPI` `client_scale` and `Xft/DPI` `XSettings` with
    /// the highest active display scale so X11/Wine apps render at native Retina sharpness with
    /// zero blurry 1× compositor upscaling.
    pub fn sync_xwayland_client_scale(&mut self) {
        let max_scale = self
            .outputs
            .iter()
            .filter(|o| !self.is_mirrored(&o.name()))
            .map(|o| o.current_scale().fractional_scale())
            .fold(1.0_f64, f64::max)
            .clamp(1.0, 4.0);
        // Use clean integer client scaling (1.0, 2.0, ...) so X11 geometries round pixel-accurately.
        let x11_scale = max_scale.round().max(1.0);
        let mut scale_changed = false;
        if let Some(client) = &self.xwayland_client
            && let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>()
        {
            scale_changed = (data.compositor_state.client_scale() - x11_scale).abs() > f64::EPSILON;
            data.compositor_state.set_client_scale(x11_scale);
        }
        if scale_changed {
            for output in &self.outputs {
                output.change_current_state(None, None, None, None);
            }
        }
        if let Some(wm) = &mut self.xwm {
            #[allow(clippy::cast_possible_truncation)]
            let xft_dpi = (96.0 * x11_scale * 1024.0).round() as i32;
            #[allow(clippy::cast_possible_truncation)]
            let gdk_scale = x11_scale.round() as i32;
            let _ = wm.set_xsettings(
                [
                    ("Xft/DPI".to_owned(), smithay::xwayland::xwm::settings::Value::Integer(xft_dpi)),
                    ("Gdk/UnscaledDPI".to_owned(), smithay::xwayland::xwm::settings::Value::Integer(96 * 1024)),
                    ("Gdk/WindowScalingFactor".to_owned(), smithay::xwayland::xwm::settings::Value::Integer(gdk_scale)),
                ]
                .into_iter(),
            );
        }
    }

    /// Preferred fractional scale for `surface`: the scale of the output hosting it (cursor surface under pointer,
    /// lock surface, layer surface, mapped window, or any popup/subsurface thereof), else the focused output, else the
    /// first output.
    #[must_use]
    pub fn scale_for_surface(&self, surface: &WlSurface) -> f64 {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some(popup) = self.popups.find_popup(&root)
            && let Ok(popup_root) = find_popup_root_surface(&popup)
        {
            root = popup_root;
        }
        let id = root.id();
        if let CursorImageStatus::Surface(cursor) = &self.cursor_status
            && cursor.id() == id
            && let Some(output) = self.output_at_point(self.pointer_location)
        {
            return output.current_scale().fractional_scale();
        }
        if let Some(picture) = &self.drag_picture
            && picture.surface.id() == id
            && let Some(output) = self.output_at_point(self.drag_picture_place(picture))
        {
            return output.current_scale().fractional_scale();
        }
        if let Some((out_name, _)) = self.lock_surfaces.iter().find(|(_, ls)| ls.wl_surface().id() == id)
            && let Some(output) = self.outputs.iter().find(|o| o.name() == *out_name)
        {
            return output.current_scale().fractional_scale();
        }
        for output in &self.outputs {
            let map = layer_map_for_output(output);
            if map.layers().any(|l| l.wl_surface().id() == id) {
                return output.current_scale().fractional_scale();
            }
        }
        if let Some(managed) = self.windows.iter().find(|m| m.window.wl_surface().is_some_and(|s| s.id() == id))
            && let Some(output) = self.output_showing(&managed.workspace)
        {
            return output.current_scale().fractional_scale();
        }
        self.focused_output()
            .or_else(|| self.outputs.first().cloned())
            .map_or(1.0, |o| o.current_scale().fractional_scale())
    }

    /// Resolve the hosting output, global anchor origin (root geometry origin), and constraint bounds for `popup`.
    fn popup_constraint_context(&self, popup: &PopupKind) -> Option<PopupConstraintContext> {
        let root = find_popup_root_surface(popup).ok()?;
        let root_id = root.id();
        if let Some(managed) = self.windows.iter().find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root_id))
            && let Some(win_loc) = self.space.element_location(&managed.window)
            && let Some(output) = self.output_showing(&managed.workspace).or_else(|| self.output_at(win_loc.to_f64()))
            && let Some(bounds) = self.usable_area_of(&output).or_else(|| self.space.output_geometry(&output))
        {
            return Some(PopupConstraintContext { output, root_origin: win_loc, bounds });
        }
        for output in &self.outputs {
            let Some(out_geo) = self.space.output_geometry(output) else {
                continue;
            };
            let map = layer_map_for_output(output);
            if let Some(layer) = map.layers().find(|l| l.wl_surface().id() == root_id)
                && let Some(layer_geo) = map.layer_geometry(layer)
            {
                return Some(PopupConstraintContext {
                    output: output.clone(),
                    root_origin: out_geo.loc + layer_geo.loc,
                    bounds: out_geo,
                });
            }
        }
        None
    }

    /// Constrain `popup` within its host output's bounds (applying `xdg_positioner` flip/slide/resize
    /// adjustments) and deliver the host output's `wl_output.enter` and fractional scale.
    pub fn constrain_popup(&self, popup: &PopupSurface, positioner: PositionerState) {
        let kind = PopupKind::Xdg(popup.clone());
        let Some(PopupConstraintContext { output, root_origin, bounds }) = self.popup_constraint_context(&kind) else {
            popup.with_pending_state(|state| {
                state.geometry = positioner.get_geometry();
                state.positioner = positioner;
            });
            return;
        };
        let wl_surface = popup.wl_surface();
        output.enter(wl_surface);
        set_tree_fractional_scale(wl_surface, output.current_scale().fractional_scale());
        let parent_offset = get_popup_toplevel_coords(&kind);
        let target = Rectangle::new(bounds.loc - root_origin - parent_offset, bounds.size);
        let mut constrained = positioner.get_unconstrained_geometry(target);
        // Defense-in-depth for clients (such as Wine/Delphi owned dialogs parented to a hidden
        // `1x1@0,0` TApplication owner) that leave `constraint_adjustment = NONE` and place a
        // popup partially or fully outside the host output: clamp it cleanly inside `target`.
        if constrained.size.w > 0 && constrained.size.w <= target.size.w {
            let min_x = target.loc.x;
            let max_x = target.loc.x + target.size.w - constrained.size.w;
            if constrained.loc.x < min_x || constrained.loc.x > max_x {
                constrained.loc.x = constrained.loc.x.clamp(min_x, max_x);
            }
        }
        if constrained.size.h > 0 && constrained.size.h <= target.size.h {
            let min_y = target.loc.y;
            let max_y = target.loc.y + target.size.h - constrained.size.h;
            if constrained.loc.y < min_y || constrained.loc.y > max_y {
                constrained.loc.y = constrained.loc.y.clamp(min_y, max_y);
            }
        }
        popup.with_pending_state(|state| {
            state.geometry = constrained;
            state.positioner = positioner;
        });
    }

    /// Return the enabled output whose logical geometry contains `pos`, if any.
    #[must_use]
    pub fn output_at_point(&self, pos: Point<f64, Logical>) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| self.space.output_geometry(o).is_some_and(|geo| geo.to_f64().contains(pos)))
            .cloned()
    }

    /// Push the current output's `wl_output.enter` / `leave` and fractional scale onto a client cursor surface and the
    /// picture of a drag whenever they change or move onto a different output.
    pub fn sync_cursor_surface_output(&self) {
        if let CursorImageStatus::Surface(surf) = &self.cursor_status {
            self.sync_surface_output_at(surf, self.pointer_location);
        }
        if let Some(picture) = &self.drag_picture {
            self.sync_surface_output_at(&picture.surface, self.drag_picture_place(picture));
        }
    }

    /// Tell `surf`, which moves with the pointer or a finger at `place`, which output it is on, and its scale.
    fn sync_surface_output_at(&self, surf: &WlSurface, place: Point<f64, Logical>) {
        let Some(current) = self.output_at_point(place) else {
            return;
        };
        for output in &self.outputs {
            if output == &current {
                output.enter(surf);
            } else {
                output.leave(surf);
            }
        }
        set_tree_fractional_scale(surf, current.current_scale().fractional_scale());
    }

    /// Where the pointer or the finger that drags `picture` is.
    fn drag_picture_place(&self, picture: &DragPicture) -> Point<f64, Logical> {
        picture.finger.map_or(self.pointer_location, |(_, place)| place)
    }

    /// The picture of the drag under way and where its top left corner goes on `out_geo`, relative to that output, if
    /// the pointer or finger that drags is there or a part of the picture reaches over from the next monitor. While
    /// the screen is locked there is none: the drag is an app's.
    pub(crate) fn drag_picture_on(
        &self,
        out_geo: Rectangle<i32, Logical>,
    ) -> Option<(&WlSurface, Point<f64, Logical>)> {
        let picture = self.drag_picture.as_ref().filter(|picture| picture.surface.alive() && !self.is_locked())?;
        let (pointer, output) = (self.drag_picture_place(picture), out_geo.to_f64());
        let corner = pointer + picture.offset.to_f64();
        let mut bounds = bbox_from_surface_tree(&picture.surface, (0, 0)).to_f64();
        bounds.loc += corner;
        (output.contains(pointer) || output.overlaps(bounds)).then(|| (&picture.surface, corner - output.loc))
    }

    /// Let the picture of the drag under way draw its next frame, if it is on `output`. True if a barrier it waited
    /// for (`wp_fifo_v1`, `wp_commit_timing_v1`) was released.
    #[must_use]
    pub fn send_drag_picture_frame(&self, output: &Output, time: Duration) -> bool {
        let shown = self.space.output_geometry(output).and_then(|geo| self.drag_picture_on(geo));
        let Some((surface, _)) = shown else {
            return false;
        };
        let no_throttle = Some(Duration::ZERO);
        send_frames_surface_tree(surface, output, time, no_throttle, |_, _| Some(output.clone()));
        Self::release_surface_frame_barriers(surface, Clock::<Monotonic>::new().now().into())
    }

    /// Push each output's fractional scale (and `wl_output` enter for lock surfaces) to every window, layer surface,
    /// cursor surface, and lock surface currently living on that output.
    pub fn sync_output_scales(&self) {
        for output in &self.outputs {
            let scale = output.current_scale().fractional_scale();
            if let Some(lock_surface) = self.lock_surfaces.get(&output.name()) {
                output.enter(lock_surface.wl_surface());
                set_tree_fractional_scale(lock_surface.wl_surface(), scale);
            }
            let surfaces: Vec<WlSurface> =
                layer_map_for_output(output).layers().map(|l| l.wl_surface().clone()).collect();
            for surface in surfaces {
                set_tree_fractional_scale(&surface, scale);
                for (popup, _) in PopupManager::popups_for_surface(&surface) {
                    output.enter(popup.wl_surface());
                    set_tree_fractional_scale(popup.wl_surface(), scale);
                }
            }
        }
        for managed in &self.windows {
            if !managed.is_visible() {
                continue;
            }
            if let Some(output) = self.output_showing(&managed.workspace)
                && let Some(surface) = managed.window.wl_surface()
            {
                let scale = output.current_scale().fractional_scale();
                set_tree_fractional_scale(&surface, scale);
                for (popup, _) in PopupManager::popups_for_surface(&surface) {
                    output.enter(popup.wl_surface());
                    set_tree_fractional_scale(popup.wl_surface(), scale);
                }
            }
        }
        self.sync_cursor_surface_output();
    }

    /// Connector name of the resolved primary (main) enabled output: explicit user choice first, else built-in panel
    /// (`eDP-*`/`LVDS-*`/`DSI-*`), else largest external monitor.
    #[must_use]
    pub fn primary_output_name(&self) -> Option<String> {
        let candidates: Vec<PrimaryCandidate> = self
            .outputs
            .iter()
            .filter(|output| !self.is_mirrored(&output.name()))
            .map(|output| {
                let name = output.name();
                let mode =
                    output.current_mode().unwrap_or(OutputMode { size: FALLBACK_OUTPUT_SIZE.into(), refresh: 60_000 });
                let preferred_primary = self.output_meta.get(&name).is_some_and(|m| m.preferred_primary);
                PrimaryCandidate {
                    name,
                    enabled: true,
                    width: i64::from(mode.size.w),
                    height: i64::from(mode.size.h),
                    refresh_hz: f64::from(mode.refresh) / 1000.0,
                    preferred_primary,
                }
            })
            .collect();
        choose_primary_monitor(&candidates)
    }

    fn validate_monitor_request(&self, cfg: &MonitorConfig) -> Result<(bool, bool, Option<String>), String> {
        validate_monitor_config(cfg)?;
        let is_active = self.outputs.iter().any(|o| o.name() == cfg.name);
        let is_disabled = self.disabled_outputs.contains_key(&cfg.name);
        if !is_active && !is_disabled {
            return Err(format!("unknown monitor '{}'", cfg.name));
        }
        let mut resolved_mirror: Option<String> = None;
        if let Some(target) = cfg.mirror_of.as_deref().filter(|t| !t.is_empty()) {
            let root = self.resolve_mirror_root(target, &cfg.name)?;
            let remaining_independent =
                self.outputs.iter().filter(|o| o.name() != cfg.name && !self.is_mirrored(&o.name())).count();
            if remaining_independent == 0 {
                return Err("at least one display must remain independent".to_owned());
            }
            resolved_mirror = Some(root);
        }
        if let Some(wanted_mode) = cfg.mode {
            let strict_missing = self.output_meta.get(&cfg.name).is_some_and(|meta| {
                meta.strict_modes && !meta.available_modes.iter().any(|m| modes_match(*m, wanted_mode))
            });
            if strict_missing {
                return Err(format!(
                    "{} does not offer {}x{}@{:.2}",
                    cfg.name, wanted_mode.width, wanted_mode.height, wanted_mode.refresh_hz
                ));
            }
            if output_mode_from_mode(wanted_mode).is_none() {
                return Err(format!(
                    "mode {}x{}@{:.2} is out of range",
                    wanted_mode.width, wanted_mode.height, wanted_mode.refresh_hz
                ));
            }
        }
        if let Some((x, y)) = cfg.position
            && (i32::try_from(x).is_err() || i32::try_from(y).is_err())
        {
            return Err(format!("position {x}x{y} is out of range"));
        }
        Ok((is_active, is_disabled, resolved_mirror))
    }

    /// Apply a [`MonitorConfig`] to one connected output and persist it to `$XDG_STATE_HOME/neodesk/monitors.json`.
    ///
    /// # Errors
    /// Unknown monitor, invalid or unsupported values, refusing to turn off the last screen, or persistence failure.
    #[allow(clippy::too_many_lines)] // atomic validation, disable/enable/mirror transitions, and persistence
    pub fn configure_monitor(&mut self, cfg: &MonitorConfig) -> Result<(), String> {
        let (is_active, is_disabled, resolved_mirror) = self.validate_monitor_request(cfg)?;

        if !cfg.enabled {
            if is_active {
                if self.outputs.len() <= 1 {
                    return Err("the last screen cannot be turned off".to_owned());
                }
                if let Some(output) = self.detach_output(&cfg.name) {
                    self.disabled_outputs.insert(cfg.name.clone(), DisabledOutput { output });
                    self.protocols.output_power_on.insert(cfg.name.clone(), false);
                    self.pending_drm_monitor_changes.push(DrmMonitorChange::Disable { name: cfg.name.clone() });
                }
            }
            if let Some(meta) = self.output_meta.get_mut(&cfg.name) {
                meta.preferred_primary = false;
                meta.mirror_of = None;
                if let Some(saved) = meta.independent_scale.take()
                    && let Some(disabled) = self.disabled_outputs.get(&cfg.name)
                {
                    disabled.output.change_current_state(None, None, Some(Scale::Fractional(saved)), None);
                }
            }
            self.persist_monitor(&cfg.name, false)?;
            return Ok(());
        }

        let was_mirrored = self.is_mirrored(&cfg.name);
        let output = if is_disabled {
            let Some(disabled) = self.disabled_outputs.remove(&cfg.name) else {
                return Err(format!("unknown monitor '{}'", cfg.name));
            };
            disabled.output
        } else {
            let Some(found) = self.outputs.iter().find(|o| o.name() == cfg.name).cloned() else {
                return Err(format!("unknown monitor '{}'", cfg.name));
            };
            found
        };

        let old_mode = output.current_mode();
        let new_mode = cfg.mode.and_then(output_mode_from_mode);
        let new_transform = cfg.transform.and_then(transform_from_i64);
        let new_scale = if resolved_mirror.is_some() { None } else { cfg.scale.map(Scale::Fractional) };
        if new_mode.is_some() || new_transform.is_some() || new_scale.is_some() {
            output.change_current_state(new_mode, new_transform, new_scale, None);
        }

        if let Some(meta) = self.output_meta.get_mut(&cfg.name) {
            if let Some(wanted_mode) = cfg.mode
                && !meta.strict_modes
                && !meta.available_modes.iter().any(|m| modes_match(*m, wanted_mode))
            {
                meta.available_modes.push(WireMode::from(wanted_mode));
            }
            meta.custom_position =
                cfg.position.and_then(|(x, y)| Some(Point::from((i32::try_from(x).ok()?, i32::try_from(y).ok()?))));
            meta.mirror_of.clone_from(&resolved_mirror);
            if resolved_mirror.is_some() {
                meta.preferred_primary = false;
                if let Some(s) = cfg.scale {
                    meta.independent_scale = Some(s);
                }
            } else if cfg.scale.is_some() {
                meta.independent_scale = None;
            }
        }
        // Any third display that previously mirrored this output must now point at the new root source.
        if let Some(ref root) = resolved_mirror {
            for (other, other_meta) in &mut self.output_meta {
                if other != &cfg.name && other_meta.mirror_of.as_deref() == Some(cfg.name.as_str()) {
                    other_meta.mirror_of = Some(root.clone());
                }
            }
        }
        if resolved_mirror.is_none()
            && let Some(primary) = cfg.primary
        {
            if primary {
                for (other_name, other_meta) in &mut self.output_meta {
                    other_meta.preferred_primary = *other_name == cfg.name;
                }
            } else if let Some(meta) = self.output_meta.get_mut(&cfg.name) {
                meta.preferred_primary = false;
            }
        }
        if let Some(vrr) = cfg.vrr {
            self.protocols.output_vrr.insert(cfg.name.clone(), vrr);
        }

        if is_disabled {
            let global = output.create_global::<Self>(&self.display_handle);
            self.output_globals.insert(cfg.name.clone(), global);
            self.wake_screens();
            self.protocols.output_power_on.insert(cfg.name.clone(), true);
            self.outputs.push(output);
            self.relayout_outputs();
            if resolved_mirror.is_none() {
                self.output_joined(&cfg.name);
            }
            self.sync_output_scales();
            self.protocols.notify_outputs_changed(&self.outputs);
            self.pending_drm_monitor_changes.push(DrmMonitorChange::Enable { name: cfg.name.clone() });
        } else {
            if let Some(wanted_mode) = cfg.mode
                && new_mode != old_mode
            {
                self.pending_drm_monitor_changes
                    .push(DrmMonitorChange::SetMode { name: cfg.name.clone(), mode: WireMode::from(wanted_mode) });
            }
            if resolved_mirror.is_some() && !was_mirrored {
                self.output_left(&cfg.name);
            } else if resolved_mirror.is_none() && was_mirrored {
                self.output_joined(&cfg.name);
            }
            self.relayout_outputs();
            self.sync_output_scales();
            self.relayout_workspace();
            self.protocols.notify_outputs_changed(&self.outputs);
        }

        self.needs_redraw = true;
        self.persist_monitor(&cfg.name, true)
    }

    fn persist_monitor(&mut self, name: &str, enabled: bool) -> Result<(), String> {
        let output = self
            .outputs
            .iter()
            .find(|o| o.name() == name)
            .or_else(|| self.disabled_outputs.get(name).map(|d| &d.output))
            .ok_or_else(|| format!("unknown monitor '{name}'"))?;
        let meta = self.output_meta.get(name);
        let edid = meta.map_or("", |m| m.edid_id.as_str()).to_owned();
        let mode = output.current_mode().map(|m| Mode {
            width: i64::from(m.size.w),
            height: i64::from(m.size.h),
            refresh_hz: f64::from(m.refresh) / 1000.0,
        });
        let position = meta.and_then(|m| m.custom_position).map(|p| (i64::from(p.x), i64::from(p.y)));
        let configured_scale =
            meta.and_then(|m| m.independent_scale).unwrap_or_else(|| output.current_scale().fractional_scale());
        let saved = MonitorConfig {
            name: name.to_owned(),
            enabled,
            mode,
            position,
            scale: Some(configured_scale),
            transform: Some(transform_to_i64(output.current_transform())),
            vrr: Some(self.protocols.vrr_for(name)),
            mirror_of: meta.and_then(|m| m.mirror_of.clone()),
            primary: meta.and_then(|m| m.preferred_primary.then_some(true)),
        };
        self.monitor_store.upsert(name, &edid, saved);
        self.monitor_store.save(&self.monitors_store_path)
    }

    /// Give an output that joined the layout a workspace of its own: the active one when it is the only output,
    /// else the lowest-numbered workspace no other output shows. The first output to join takes focus.
    fn output_joined(&mut self, name: &str) {
        let workspace =
            if self.output_workspaces.is_empty() { self.active_workspace.clone() } else { self.first_free_workspace() };
        self.output_workspaces.insert(name.to_owned(), workspace);
        if self.focused_output_name.is_none() {
            self.focused_output_name = Some(name.to_owned());
        }
        self.sync_space();
        self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
    }

    /// An output left the layout: its workspace stays, unshown, with its windows (any output can show it again),
    /// and focus moves to a remaining output.
    fn output_left(&mut self, name: &str) {
        let removed = self.output_workspaces.remove(name).is_some();
        let mut emitted = false;
        if self.focused_output_name.as_deref() == Some(name) {
            self.focused_output_name = None;
            let next = self.outputs.iter().map(Output::name).find(|n| self.output_workspaces.contains_key(n));
            if let Some(next) = next {
                let prev_ws = self.active_workspace.clone();
                self.focus_output(&next);
                emitted = self.active_workspace != prev_ws;
            }
            self.sync_space();
            self.focus_top_on_active_workspace();
        } else {
            self.sync_space();
        }
        if removed && !emitted {
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        }
    }

    /// The lowest-numbered workspace that no output shows.
    fn first_free_workspace(&self) -> String {
        // With n outputs at most n workspaces are shown, so one of the first n + 1 numbers is free.
        (1..=self.outputs.len() + 1)
            .map(|n| n.to_string())
            .find(|ws| !self.output_workspaces.values().any(|shown| shown == ws))
            .unwrap_or_else(|| DEFAULT_WORKSPACE.to_owned())
    }

    /// Focus the output `name`: new windows open on it and workspace keys act on the workspace it shows.
    pub fn focus_output(&mut self, name: &str) {
        if self.focused_output_name.as_deref() == Some(name) {
            return;
        }
        let Some(workspace) = self.output_workspaces.get(name).cloned() else {
            return;
        };
        self.focused_output_name = Some(name.to_owned());
        if workspace != self.active_workspace {
            self.active_workspace.clone_from(&workspace);
            self.clear_workspace_urgent(&workspace);
            self.emit_event(&Event::WorkspaceChanged { workspace });
        }
    }

    /// Remember a touch device and what it reports about its panel.
    pub fn add_touch_device(&mut self, id: String, device: crate::touch::TouchDevice) {
        self.touch_devices.insert(id, device);
    }

    /// Forget a touch device that went away.
    pub fn remove_touch_device(&mut self, id: &str) {
        self.touch_devices.remove(id);
    }

    /// The monitor a touch from `device_id` lands on: the one that device drives ([`crate::touch::monitor_for`]),
    /// else the focused monitor.
    #[must_use]
    pub fn touch_output(&self, device_id: &str) -> Option<Output> {
        if !self.input_prefs.touch_output.is_empty()
            && let Some(explicit) = self.outputs.iter().find(|o| o.name() == self.input_prefs.touch_output).cloned()
        {
            return Some(explicit);
        }
        let monitors: Vec<crate::touch::MonitorSize> = self
            .outputs
            .iter()
            .map(|o| {
                let size = o.physical_properties().size;
                crate::touch::MonitorSize { name: o.name(), size_mm: (size.w, size.h) }
            })
            .collect();
        self.touch_devices
            .get(device_id)
            .and_then(|device| crate::touch::monitor_for(device, &monitors))
            .and_then(|name| self.outputs.iter().find(|o| o.name() == name).cloned())
            .or_else(|| self.focused_output())
            .or_else(|| self.outputs.first().cloned())
    }

    /// The focused output.
    #[must_use]
    pub fn focused_output(&self) -> Option<Output> {
        let name = self.focused_output_name.as_deref()?;
        self.outputs.iter().find(|o| o.name() == name).cloned()
    }

    /// The output showing `workspace`.
    #[must_use]
    pub fn output_showing(&self, workspace: &str) -> Option<Output> {
        let name = self.output_workspaces.iter().find(|(_, shown)| shown.as_str() == workspace).map(|(n, _)| n)?;
        self.outputs.iter().find(|o| &o.name() == name).cloned()
    }

    /// The output in the layout that contains `pos`.
    #[must_use]
    pub fn output_at(&self, pos: Point<f64, Logical>) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| self.space.output_geometry(o).is_some_and(|geo| geo.to_f64().contains(pos)))
            .cloned()
    }

    /// The monitor a workspace is reported on: the one showing it, else the first monitor (where its bar lists it,
    /// and a click there shows it).
    fn monitor_of_workspace(&self, workspace: &str) -> String {
        self.output_showing(workspace).or_else(|| self.outputs.first().cloned()).map_or_default(|o| o.name())
    }

    /// `output`'s usable area in global logical coordinates: its geometry less the layer-shell exclusive zones (the
    /// layer map works in output-local coordinates).
    fn usable_area_of(&self, output: &Output) -> Option<Rectangle<i32, Logical>> {
        let geo = self.space.output_geometry(output)?;
        let zone = layer_map_for_output(output).non_exclusive_zone();
        Some(Rectangle::new(geo.loc + zone.loc, zone.size))
    }

    /// The usable area of the output showing `workspace`, or of the focused output when none shows it.
    #[must_use]
    pub fn workspace_area(&self, workspace: &str) -> Rectangle<i32, Logical> {
        self.output_showing(workspace)
            .or_else(|| self.focused_output())
            .or_else(|| self.outputs.first().cloned())
            .and_then(|o| self.usable_area_of(&o))
            .unwrap_or_else(|| Rectangle::from_size(FALLBACK_OUTPUT_SIZE.into()))
    }

    /// Map every window an output shows, unmap the rest, then tile every output.
    fn sync_space(&mut self) {
        for m in &self.windows {
            let shown = m.is_visible() && self.output_workspaces.values().any(|ws| *ws == m.workspace);
            if !shown {
                self.space.unmap_elem(&m.window);
            } else if self.space.element_location(&m.window).is_none() {
                self.space.map_element(m.window.clone(), m.last_frame.map_or_else(Point::default, |f| f.loc), false);
            }
        }
        self.relayout_workspace();
        self.sync_idle_inhibitors();
    }

    /// Somebody uses the PC: the idle times start again, and screens that are off light up.
    pub fn notify_user_activity(&mut self) {
        self.restart_idle_times();
        self.wake_screens();
    }

    /// Tell `ext-idle-notify-v1` listeners of fresh input.
    pub(crate) fn restart_idle_times(&mut self) {
        self.idle_notifier_state.notify_activity(&self.seat);
    }

    /// True when `surface` currently has a committed non-null buffer attached.
    fn surface_has_buffer(surface: &WlSurface) -> bool {
        smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| s.buffer().is_some())
            .unwrap_or(false)
    }

    /// Resolve a `WlSurface` (possibly a subsurface or `xdg_popup`) up to its root toplevel, layer, or lock surface.
    fn idle_inhibitor_root_surface(&self, surface: &WlSurface) -> WlSurface {
        let mut root = surface.clone();
        for _ in 0..16 {
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(popup) = self.popups.find_popup(&root)
                && let Ok(parent) = find_popup_root_surface(&popup)
                && parent.id() != root.id()
            {
                root = parent;
                continue;
            }
            break;
        }
        root
    }

    /// True when `surface` itself or any descendant surface (subsurface/popup) holds an idle inhibitor.
    pub(crate) fn has_idle_inhibitor_in_subtree(&self, surface: &WlSurface) -> bool {
        let target_id = surface.id();
        self.idle_inhibitors.iter().any(|(s, _)| {
            if s.id() == target_id {
                return true;
            }
            let mut cur = s.clone();
            for _ in 0..16 {
                if let Some(parent) = get_parent(&cur) {
                    if parent.id() == target_id {
                        return true;
                    }
                    cur = parent;
                    continue;
                }
                if let Some(popup) = self.popups.find_popup(&cur)
                    && let Ok(parent) = find_popup_root_surface(&popup)
                    && parent.id() != cur.id()
                {
                    if parent.id() == target_id {
                        return true;
                    }
                    cur = parent;
                    continue;
                }
                break;
            }
            false
        })
    }

    /// True when `managed` sits behind a different mapped, non-minimised fullscreen window on the same
    /// workspace in front-to-back compositor stacking order (`space.elements().rev()`).
    fn is_occluded_by_fullscreen(&self, managed: &ManagedWindow) -> bool {
        for elem in self.space.elements().rev() {
            if *elem == managed.window {
                return false;
            }
            if self.windows.iter().any(|other| {
                other.window == *elem
                    && other.address != managed.address
                    && other.fullscreen
                    && !other.minimised
                    && matches!(other.mapping, SurfaceMappingState::Mapped)
                    && other.workspace == managed.workspace
            }) {
                return true;
            }
        }
        false
    }

    /// Whether a fullscreen window on `output` covers what is on the top layer: the bar and the resting dock. At most
    /// dialogs are in front of it then. What has to be seen over it is on the overlay layer.
    #[must_use]
    pub fn panels_are_covered(&self, output: &Output) -> bool {
        let Some(workspace) = self.output_workspaces.get(&output.name()) else { return false };
        self.space
            .elements()
            .rev()
            .filter_map(|window| self.windows.iter().find(|m| m.window == *window))
            .filter(|m| !m.minimised && m.mapping == SurfaceMappingState::Mapped && m.workspace == *workspace)
            .find(|m| m.fullscreen || !(m.is_auxiliary_tiny() || self.window_is_floating_child(m)))
            .is_some_and(|m| m.fullscreen)
    }

    /// Tell the desktop of each monitor where that changed ([`Self::panels_are_covered`]). Many things change it: a
    /// window's first picture, a dialog that closes, a window in front of it, another workspace. So every round of the
    /// event loop looks.
    pub(crate) fn tell_covered_panels(&mut self) {
        let covered: BTreeSet<String> =
            self.outputs.iter().filter(|output| self.panels_are_covered(output)).map(Output::name).collect();
        if covered == self.told_covered_panels {
            return;
        }
        let told = std::mem::replace(&mut self.told_covered_panels, covered.clone());
        for monitor in told.symmetric_difference(&covered) {
            let covered = covered.contains(monitor);
            self.emit_event(&Event::PanelsCoveredChanged { monitor: monitor.clone(), covered });
        }
    }

    /// Make the window at `idx` fullscreen or not, and tell its app and the desktop. The caller lays the windows out
    /// again.
    pub(crate) fn set_fullscreen(&mut self, idx: usize, fullscreen: bool) {
        let managed = &mut self.windows[idx];
        if let Some(toplevel) = managed.window.toplevel() {
            toplevel.with_pending_state(|state| {
                if fullscreen {
                    state.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    state.states.unset(xdg_toplevel::State::Fullscreen);
                }
            });
        } else if let Some(x11) = managed.window.x11_surface() {
            let _ = x11.set_fullscreen(fullscreen);
        }
        if managed.fullscreen != fullscreen {
            managed.fullscreen = fullscreen;
            let address = managed.address.clone();
            self.emit_event(&Event::WindowFullscreenChanged { address, fullscreen });
        }
    }

    /// True when `managed` is mapped with a live buffer, not minimised, on a workspace shown by an active output,
    /// and not covered by another fullscreen window.
    fn is_window_visible_for_idle_inhibit(&self, managed: &ManagedWindow) -> bool {
        !managed.minimised
            && matches!(managed.mapping, SurfaceMappingState::Mapped)
            && self.output_workspaces.values().any(|ws| *ws == managed.workspace)
            && !self.is_occluded_by_fullscreen(managed)
    }

    /// Active compositor-side idle inhibitors currently keeping screens awake (visible `zwp_idle_inhibitor_v1`
    /// surfaces per the protocol's visibility rule, plus Game Mode when enabled).
    #[must_use]
    pub fn wire_idle_inhibitors(&self) -> Vec<WireIdleInhibitor> {
        let mut active = Vec::new();
        for (surface, _) in &self.idle_inhibitors {
            if !surface.alive() || !Self::surface_has_buffer(surface) {
                continue;
            }
            let root = self.idle_inhibitor_root_surface(surface);
            if self.is_locked() {
                continue;
            }
            if let Some(managed) = self.windows.iter().find(|m| {
                m.window.toplevel().is_some_and(|t| t.wl_surface().id() == root.id())
                    || m.window.x11_surface().and_then(X11Surface::wl_surface).is_some_and(|s| s.id() == root.id())
            }) {
                if self.is_window_visible_for_idle_inhibit(managed) {
                    let app_id = {
                        let current = managed.app_id();
                        if current.trim().is_empty() { managed.initial_class.clone() } else { current }
                    };
                    active.push(WireIdleInhibitor { app_id, title: managed.title(), reason: String::new() });
                }
                continue;
            }
            let layer_ns = self.outputs.iter().find_map(|output| {
                let map = layer_map_for_output(output);
                map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                    .filter(|_| Self::surface_has_buffer(&root))
                    .map(|layer| layer.namespace().to_owned())
            });
            if let Some(ns) = layer_ns {
                active.push(WireIdleInhibitor { app_id: ns.clone(), title: ns, reason: String::new() });
            }
        }
        if self.game_mode.enabled {
            active.push(WireIdleInhibitor {
                app_id: String::new(),
                title: "Game Mode".to_owned(),
                reason: "Keeping screen on".to_owned(),
            });
        }
        active
    }

    fn sync_idle_inhibitors_inner(&mut self, emit_change_event: bool) {
        self.idle_inhibitors.retain(|(surface, count)| *count > 0 && surface.alive());
        let active = self.wire_idle_inhibitors();
        let lock_surface_inhibits = self.is_locked()
            && self.idle_inhibitors.iter().any(|(surface, _)| {
                Self::surface_has_buffer(surface) && {
                    let root = self.idle_inhibitor_root_surface(surface);
                    self.lock_surfaces.values().any(|ls| ls.wl_surface().id() == root.id())
                }
            });
        self.idle_notifier_state.set_is_inhibited(!active.is_empty() || lock_surface_inhibits);
        if active != self.last_wire_idle_inhibitors {
            self.last_wire_idle_inhibitors = active;
            if emit_change_event {
                self.emit_event(&Event::IdleInhibitorsChanged);
            }
        }
    }

    /// Prune dead idle-inhibitor surfaces, enforce surface visibility per `zwp_idle_inhibit_manager_v1`,
    /// synchronize `ext-idle-notify-v1` inhibition state, and notify IPC listeners when the active set changes.
    pub fn sync_idle_inhibitors(&mut self) {
        self.sync_idle_inhibitors_inner(true);
    }

    /// Enable or disable native compositor Game Mode (VRR + Direct Scanout + idle inhibition).
    pub fn set_game_mode(&mut self, enabled: bool) {
        if self.game_mode.enabled == enabled {
            return;
        }
        self.game_mode.enabled = enabled;
        self.sync_idle_inhibitors_inner(false);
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
        let workspace = self.parent_workspace_for_window(&window).unwrap_or_else(|| self.active_workspace.clone());
        let mut managed = ManagedWindow {
            id,
            address: address.clone(),
            stable_id: String::new(),
            window: window.clone(),
            workspace,
            minimised: false,
            fullscreen: false,
            focus_rank: rank,
            initial_class: String::new(),
            foreign_handle: None,
            last_frame: None,
            last_size_bounds: (Size::default(), Size::default()),
            last_floating_size: Size::default(),
            auxiliary_tiny: false,
            mapping: if window.x11_surface().is_some() {
                SurfaceMappingState::Mapped
            } else {
                SurfaceMappingState::PendingInitialBuffer
            },
            answer: Answer::default(),
            pending_tile_loc: None,
            tile_rect: None,
            modal_dialog: false,
            user_floating: false,
            user_tiled: false,
            floating_pos: None,
            floating_size: None,
            cascade: None,
            transition: None,
        };
        managed.initial_class = managed.app_id();
        let target_ws = managed.workspace.clone();
        let handle = self.foreign_toplevel_list_state.new_toplevel::<Self>(managed.title(), managed.app_id());
        // Capture looks windows up by the foreign-toplevel identifier, so the IPC stable id must be that value.
        managed.stable_id = handle.identifier();
        managed.foreign_handle = Some(handle);
        self.windows.push(managed);
        self.space.map_element(window, (0, 0), true);
        self.sync_space();
        let wire = self.windows.iter().find(|w| w.address == address).map(|m| self.wire_window_for(m));
        if target_ws == self.active_workspace {
            self.focus_window_for_app(&address);
        } else {
            // Keep the user on their current workspace and pulse the background workspace indicator.
            self.mark_workspace_urgent(&target_ws);
        }
        if let Some(w) = wire {
            self.emit_event(&Event::WindowOpened { window: w });
        }
        address
    }

    /// Synchronize a Wayland `xdg_toplevel`'s mapped/unmapped state on every `wl_surface.commit`.
    ///
    /// Per the `xdg-shell` specification, committing a `null` buffer to a mapped `xdg_toplevel`
    /// unmaps the window (used by GTK/Qt/Electron apps on close/hide). Unmapping removes it from
    /// tiling, focus, workspace counts, and the top bar immediately so no ghost tile lingers, and
    /// re-attaching a non-null buffer later cleanly restores it.
    pub fn sync_wayland_surface_mapping(&mut self, root: &WlSurface) {
        let has_buffer = smithay::backend::renderer::utils::with_renderer_surface_state(root, |s| s.buffer().is_some())
            .unwrap_or(false);
        let Some(idx) =
            self.windows.iter().position(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == root.id()))
        else {
            return;
        };
        if has_buffer {
            if self.windows[idx].is_unmapped() {
                let address = self.windows[idx].address.clone();
                let title = self.windows[idx].title();
                let app_id = self.windows[idx].app_id();
                let handle = self.foreign_toplevel_list_state.new_toplevel::<Self>(title, app_id);
                self.windows[idx].stable_id = handle.identifier();
                self.windows[idx].foreign_handle = Some(handle);
                self.windows[idx].mapping = SurfaceMappingState::Mapped;
                self.windows[idx].answer = Answer::default();
                self.windows[idx].workspace.clone_from(&self.active_workspace);
                let win = self.windows[idx].window.clone();
                self.space.map_element(win, (0, 0), true);
                self.relayout_workspace();
                let wire = self.wire_window_for(&self.windows[idx]);
                self.focus_window_for_app(&address);
                self.emit_event(&Event::WindowOpened { window: wire });
                self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
                self.sync_idle_inhibitors();
                self.needs_redraw = true;
            } else if self.windows[idx].mapping == SurfaceMappingState::PendingInitialBuffer {
                // First non-null buffer commit (`#120`): the window is now ready to paint at its
                // provisional tile size, so bring it on top and run normal dwindle layout now
                // (never shrinking neighbors earlier while it still had no picture).
                self.windows[idx].mapping = SurfaceMappingState::Mapped;
                let win = self.windows[idx].window.clone();
                self.space.raise_element(&win, false);
                self.relayout_workspace();
                self.sync_idle_inhibitors();
                self.needs_redraw = true;
            } else {
                self.windows[idx].mapping = SurfaceMappingState::Mapped;
            }
        } else if self.windows[idx].mapping == SurfaceMappingState::Mapped {
            let address = self.windows[idx].address.clone();
            let was_waydroid = self.windows[idx].app_id().starts_with("waydroid.");
            let win = self.windows[idx].window.clone();
            let handle = self.windows[idx].foreign_handle.take();
            self.windows[idx].mapping = SurfaceMappingState::Unmapped;
            self.windows[idx].answer = Answer::default();
            self.space.unmap_elem(&win);
            if let Some(h) = handle {
                self.foreign_toplevel_list_state.remove_toplevel(&h);
            }
            self.emit_event(&Event::WindowClosed { address });
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
            self.relayout_workspace();
            if was_waydroid {
                self.resync_active_waydroid_display();
            }
            self.focus_top_on_active_workspace();
            self.sync_idle_inhibitors();
            self.needs_redraw = true;
        } else if self.windows[idx].is_unmapped() {
            // Follow-up null-buffer commit while unmapped (xdg-shell remap handshake): send a fresh
            // configure so clients waiting for configure before re-attaching a buffer can remap cleanly.
            if let Some(toplevel) = self.windows[idx].window.toplevel() {
                toplevel.send_configure();
            }
        }
    }

    /// Explicitly remove a managed window by its Wayland `ToplevelSurface` on `toplevel_destroyed`.
    pub fn remove_window_by_toplevel(&mut self, surface: &smithay::wayland::shell::xdg::ToplevelSurface) {
        if let Some(idx) = self.windows.iter().position(|m| m.window.toplevel().is_some_and(|t| t == surface)) {
            self.remove_window_at(idx);
        }
    }

    /// Explicitly remove a managed window by its `X11Surface` on `unmapped_window` / `destroyed_window`.
    pub fn remove_window_by_x11(&mut self, surface: &X11Surface) -> bool {
        if let Some(idx) = self.windows.iter().position(|m| m.window.x11_surface().is_some_and(|x| x == surface)) {
            self.remove_window_at(idx);
            true
        } else {
            false
        }
    }

    fn remove_window_at(&mut self, idx: usize) {
        let parent_addr = self.windows.get(idx).and_then(|m| self.parent_address_for_window(&m.window));
        let removed = self.windows.remove(idx);
        let was_waydroid = removed.app_id().starts_with("waydroid.");
        self.space.unmap_elem(&removed.window);
        if let Some(ref handle) = removed.foreign_handle {
            self.foreign_toplevel_list_state.remove_toplevel(handle);
        }
        if !removed.is_unmapped() {
            self.emit_event(&Event::WindowClosed { address: removed.address });
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        }
        self.relayout_workspace();
        if was_waydroid {
            self.resync_active_waydroid_display();
        }
        // When a floating child/modal dialog closes, return keyboard focus directly to its parent window.
        let focused_parent = parent_addr.as_deref().is_some_and(|addr| {
            self.windows.iter().any(|m| m.address == addr && m.is_visible() && m.workspace == self.active_workspace)
                && self.focus_window_for_app(addr)
        });
        if !focused_parent {
            self.focus_top_on_active_workspace();
        }
        self.sync_idle_inhibitors();
        self.needs_redraw = true;
    }

    /// Update compositor `Shift` held state and broadcast [`Event::ShiftStateChanged`] on transitions.
    pub fn set_shift_held(&mut self, pressed: bool) {
        let effective = !self.is_locked() && pressed;
        if self.shift_held != effective {
            self.shift_held = effective;
            self.emit_event(&Event::ShiftStateChanged { pressed: effective });
            self.update_border_hover_cursor();
        }
    }

    /// Effective cursor image to paint (honors active shared-border resize/rearrange override when unlocked).
    #[must_use]
    pub fn effective_cursor(&self) -> CursorImageStatus {
        if !self.is_locked()
            && let Some(icon) = self.border_cursor_override
        {
            return CursorImageStatus::Named(icon);
        }
        self.cursor_status.clone()
    }

    /// Hit-test whether the pointer currently sits over a shared border between adjacent tiled windows (`H245`).
    #[must_use]
    pub fn tiled_border_under_pointer(&self) -> Option<(String, crate::layout::SplitBorderHit)> {
        if self.is_locked() {
            return None;
        }
        let pos = self.pointer_location;
        // Never steal clicks or hover cursors from interactive layer surfaces (bar, dock, launcher, popups).
        for target_layer in crate::backend::layers_around_windows(self, pos).0 {
            if crate::backend::layer_focus_under(self, pos, *target_layer).is_some() {
                return None;
            }
        }
        if crate::backend::window_popup_under_on_output(self, pos).is_some() {
            return None;
        }
        // Never intercept clicks over floating child modals/dialogs sitting above tiled panes.
        if let Some((win, _)) = self.window_under_on_output(pos)
            && self
                .windows
                .iter()
                .find(|m| m.window == win)
                .is_some_and(|m| m.fullscreen || self.window_is_floating_child(m))
        {
            return None;
        }
        let output = self.output_at(pos)?;
        let workspace = self.output_workspaces.get(&output.name())?.clone();
        if self.windows.iter().any(|m| m.is_visible() && m.workspace == workspace && m.fullscreen) {
            return None;
        }
        let tree = self.dwindle.get(&workspace).and_then(Option::as_ref)?;
        let area = self.workspace_area(&workspace);
        #[allow(clippy::cast_possible_truncation)] // logical pointer coords fit in i32
        let pt = Point::from((pos.x.round() as i32, pos.y.round() as i32));
        let hit = crate::layout::split_border_at(tree, area, self.gaps, pt)?;
        Some((workspace, hit))
    }

    /// Refresh the compositor cursor override when hovering or dragging a shared tiled border (`H245`).
    pub fn update_border_hover_cursor(&mut self) {
        let next = if self.is_locked() {
            None
        } else if let Some(grab) = &self.active_grab {
            match &grab.mode {
                GrabMode::Move => Some(CursorIcon::Grabbing),
                GrabMode::SplitResize { h_leaf: Some(_), v_leaf: Some(_), .. } => Some(CursorIcon::Move),
                GrabMode::SplitResize { h_leaf: Some(_), v_leaf: None, .. } => Some(CursorIcon::ColResize),
                GrabMode::SplitResize { h_leaf: None, v_leaf: Some(_), .. } => Some(CursorIcon::RowResize),
                GrabMode::SplitResize { .. } => None,
                GrabMode::Resize { top, bottom, left, right } => match (*top || *bottom, *left || *right) {
                    (true, true) => Some(CursorIcon::NwseResize),
                    (false, true) => Some(CursorIcon::EwResize),
                    (true, false) => Some(CursorIcon::NsResize),
                    (false, false) => None,
                },
            }
        } else if let Some((_, hit)) = self.tiled_border_under_pointer() {
            // Never query `seat.get_keyboard().modifier_state()` here: `set_shift_held` is called from
            // `KeyboardTarget::modifiers` while Smithay holds the keyboard mutex (`C1`). `self.shift_held`
            // is already synchronized on every modifier transition.
            if self.shift_held {
                Some(CursorIcon::Grab)
            } else if hit.vertical_seam_leaf.is_some() && hit.horizontal_seam_leaf.is_some() {
                Some(CursorIcon::Move)
            } else if hit.vertical_seam_leaf.is_some() {
                Some(CursorIcon::ColResize)
            } else {
                Some(CursorIcon::RowResize)
            }
        } else {
            None
        };
        if self.border_cursor_override != next {
            self.border_cursor_override = next;
            self.needs_redraw = true;
        }
    }

    /// Try to start a compositor-owned pointer grab (`Super+Drag`, shared-border resize drag, or
    /// `Shift`+border rearrange drag). Returns `true` if the press was consumed (`H245`).
    pub fn try_begin_pointer_grab(&mut self, button: u32) -> bool {
        const BTN_LEFT: u32 = 0x110;
        const BTN_RIGHT: u32 = 0x111;
        if self.is_locked() || (button != BTN_LEFT && button != BTN_RIGHT) {
            return false;
        }
        let (super_held, shift_held) = self.seat.get_keyboard().map_or((false, self.shift_held), |k| {
            let m = k.modifier_state();
            (m.logo, m.shift || self.shift_held)
        });
        if super_held {
            crate::handlers::focus_at(self, self.pointer_location);
            if let Some(addr) = self.blocked_window_under_pointer().or_else(|| self.focused_window_address()) {
                self.super_chord_dirty = true;
                let mode = if button == BTN_LEFT {
                    GrabMode::Move
                } else {
                    GrabMode::Resize { top: false, bottom: true, left: false, right: true }
                };
                return self.begin_window_grab(&addr, mode, Some(button));
            }
        }
        if button == BTN_LEFT
            && let Some((workspace, hit)) = self.tiled_border_under_pointer()
        {
            if shift_held {
                self.focus_window_by_address(&hit.hover_leaf);
                if self.begin_window_grab(&hit.hover_leaf, GrabMode::Move, Some(button)) {
                    if let Some(grab) = self.active_grab.as_mut() {
                        grab.border_sibling = Some(hit.sibling_leaf);
                    }
                    self.update_border_hover_cursor();
                    return true;
                }
            } else {
                let anchor = hit
                    .vertical_seam_leaf
                    .clone()
                    .or_else(|| hit.horizontal_seam_leaf.clone())
                    .unwrap_or_else(|| hit.hover_leaf.clone());
                let mode = GrabMode::SplitResize {
                    workspace,
                    h_leaf: hit.vertical_seam_leaf,
                    v_leaf: hit.horizontal_seam_leaf,
                };
                if self.begin_window_grab(&anchor, mode, Some(button)) {
                    self.update_border_hover_cursor();
                    return true;
                }
            }
        }
        false
    }

    /// The window under the pointer if the focus is in the modal dialog that blocks it: it can be moved all the same.
    fn blocked_window_under_pointer(&self) -> Option<String> {
        let (window, _) = self.window_under_on_output(self.pointer_location)?;
        let idx = self.windows.iter().position(|m| m.window == window)?;
        let dialog = self.with_modal_dialogs(idx).pop()?;
        (self.focused_window_address().as_ref() == Some(&self.windows[dialog].address))
            .then(|| self.windows[idx].address.clone())
    }

    /// Reap dead Wayland clipboard and primary selections immediately after any client disconnects
    /// so `ext-data-control` / `zwlr-data-control` watchers (`ClipboardService`) receive
    /// `Selection(None)` right away and take over persistence without a blank-paste window (`H185`).
    pub fn reap_dead_selections(&mut self) {
        if self.is_locked() || !CLIENT_DISCONNECTED.swap(false, Ordering::AcqRel) {
            return;
        }
        let focused_client = self
            .seat
            .get_keyboard()
            .and_then(|kb| kb.current_focus())
            .and_then(|target| target.wl_surface().map(std::borrow::Cow::into_owned))
            .and_then(|surface| self.display_handle.get_client(surface.id()).ok());
        if let Some(client) = focused_client {
            set_data_device_focus(&self.display_handle, &self.seat, None);
            set_data_device_focus(&self.display_handle, &self.seat, Some(client.clone()));
            set_primary_focus(&self.display_handle, &self.seat, None);
            set_primary_focus(&self.display_handle, &self.seat, Some(client));
        } else {
            let probe_client = self.outputs.iter().find_map(|output| {
                let map = layer_map_for_output(output);
                map.layers().find_map(|layer| self.display_handle.get_client(layer.wl_surface().id()).ok())
            });
            if let Some(probe) = probe_client {
                set_data_device_focus(&self.display_handle, &self.seat, Some(probe.clone()));
                set_data_device_focus(&self.display_handle, &self.seat, None);
                set_primary_focus(&self.display_handle, &self.seat, Some(probe));
                set_primary_focus(&self.display_handle, &self.seat, None);
            }
        }
    }

    /// Remove any managed window or lock surface whose underlying Wayland object has been destroyed.
    pub fn prune_closed_windows(&mut self) {
        self.lock_surfaces.retain(|_, surface| surface.alive());
        let mut closed = Vec::new();
        let mut removed_handles = Vec::new();
        let mut any_removed = false;
        self.windows.retain_mut(|m| {
            let alive = m.window.alive();
            if !alive {
                any_removed = true;
                self.space.unmap_elem(&m.window);
                if let Some(handle) = m.foreign_handle.take() {
                    removed_handles.push(handle);
                }
                if !m.is_unmapped() {
                    closed.push(m.address.clone());
                }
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
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        }
        if any_removed {
            self.relayout_workspace();
            self.focus_top_on_active_workspace();
            self.needs_redraw = true;
        }
        self.sync_idle_inhibitors();
    }

    /// Handle one typed IPC [`Request`] and return its [`Reply`].
    #[allow(clippy::too_many_lines)] // top-level IPC request dispatch table
    pub fn handle_request(&mut self, request: Request, from: Option<Pid>) -> Reply {
        if !matches!(request, Request::Ping)
            && (!self.windows.is_empty() || !self.lock_surfaces.is_empty() || !self.idle_inhibitors.is_empty())
        {
            self.prune_closed_windows();
        }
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
                self.switcher_has_chosen();
                if self.focus_window_by_address(&address) {
                    Reply::Ok
                } else {
                    Reply::Error { message: format!("unknown window '{address}'") }
                }
            }
            Request::WindowSwitching => Reply::WindowSwitching { switching: self.window_switching() },
            Request::WindowSwitcherStays => {
                self.switcher_stays();
                Reply::Ok
            }
            Request::ToggleFloating { address } => {
                if self.toggle_floating_window(address.as_deref()) {
                    Reply::Ok
                } else {
                    Reply::Error { message: "no target window to toggle floating".to_owned() }
                }
            }
            Request::SwapWindow { address } => {
                if self.swap_window_with_active(&address) {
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
            Request::EndProgram { address } => match self.end_program_of(&address) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::SwitchWorkspace { workspace, monitor } => {
                if workspace.trim().is_empty() {
                    return Reply::Error { message: "workspace name cannot be empty".to_owned() };
                }
                self.switch_workspace_on(&workspace, monitor.as_deref());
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
            Request::NotifyUserActivity => {
                self.notify_user_activity();
                Reply::Ok
            }
            Request::SetGameMode { enabled } => {
                self.set_game_mode(enabled);
                Reply::Ok
            }
            Request::GameModeState => {
                Reply::GameModeState { enabled: self.game_mode.enabled, vrr_active: self.game_mode.vrr_active }
            }
            Request::IdleInhibitors => Reply::IdleInhibitors { inhibitors: self.wire_idle_inhibitors() },
            Request::ReloadShortcuts => match ShortcutSet::load_or_default(&self.shortcuts_path) {
                Ok(loaded) => {
                    self.shortcuts = loaded;
                    Reply::Ok
                }
                Err(err) => Reply::Error { message: err.to_string() },
            },
            Request::ReloadConfig => self.reload_config(),
            Request::ConfigureMonitor { config } => match self.configure_monitor(&config) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::CaptureWindow { .. } | Request::CaptureWorkspace { .. } => {
                Reply::Error { message: "offscreen PNG capture requires the async IPC socket".to_owned() }
            }
            Request::WindowClick { address, x, y, button } => match self.send_window_click(&address, x, y, button) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::WindowKey { address, keycode, modifiers } => {
                match self.send_window_key(&address, keycode, &modifiers) {
                    Ok(()) => Reply::Ok,
                    Err(message) => Reply::Error { message },
                }
            }
            Request::WindowType { address, text } => match self.send_window_type(&address, &text) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::InjectKey { keycode, pressed } => match self.inject_key(keycode, pressed, from) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::InjectUnicode { codepoint } => match self.inject_unicode(codepoint) {
                Ok(()) => Reply::Ok,
                Err(message) => Reply::Error { message },
            },
            Request::ExitSession => {
                self.should_quit = true;
                self.loop_signal.stop();
                Reply::Ok
            }
        }
    }

    /// Validate and enqueue an offscreen PNG capture (`CaptureWindow` or `CaptureWorkspace`) without switching
    /// workspaces or moving any window. Sends an immediate error reply on failure, or queues `stream` onto
    /// `self.pending_file_captures` for async reply after the renderer writes the PNG atomically.
    pub(crate) fn queue_file_capture(&mut self, request: Request, mut stream: UnixStream) {
        self.prune_closed_windows();
        if self.is_locked() {
            crate::capture_render::send_ipc_reply(
                &mut stream,
                &Reply::Error { message: "session is locked".to_owned() },
            );
            return;
        }
        let (target, path_str) = match request {
            Request::CaptureWindow { address, path } => {
                let Some(managed) = self.find_window_by_handle(&address) else {
                    crate::capture_render::send_ipc_reply(
                        &mut stream,
                        &Reply::Error { message: format!("unknown window '{address}'") },
                    );
                    return;
                };
                (crate::capture_render::FileCaptureTarget::Window { stable_id: managed.stable_id.clone() }, path)
            }
            Request::CaptureWorkspace { workspace, monitor, path } => {
                if workspace.trim().is_empty() {
                    crate::capture_render::send_ipc_reply(
                        &mut stream,
                        &Reply::Error { message: "workspace name cannot be empty".to_owned() },
                    );
                    return;
                }
                if let Some(ref mon) = monitor
                    && !self.outputs.iter().any(|o| o.name() == *mon)
                {
                    crate::capture_render::send_ipc_reply(
                        &mut stream,
                        &Reply::Error { message: format!("unknown monitor '{mon}'") },
                    );
                    return;
                }
                (crate::capture_render::FileCaptureTarget::Workspace { workspace, monitor }, path)
            }
            _ => {
                crate::capture_render::send_ipc_reply(
                    &mut stream,
                    &Reply::Error { message: "not a capture request".to_owned() },
                );
                return;
            }
        };
        if path_str.trim().is_empty() || path_str.contains('\0') {
            crate::capture_render::send_ipc_reply(
                &mut stream,
                &Reply::Error { message: "invalid capture output path".to_owned() },
            );
            return;
        }
        self.pending_file_captures.push(crate::capture_render::PendingFileCapture {
            target,
            path: PathBuf::from(path_str),
            stream,
        });
        self.needs_redraw = true;
    }

    fn find_window_by_handle(&self, handle: &str) -> Option<&ManagedWindow> {
        self.windows.iter().find(|w| w.address == handle || w.stable_id == handle)
    }

    /// Record whether a DRM output currently has a page flip queued awaiting `VBlank` (`#521`).
    pub fn set_output_waiting_vblank(&mut self, output: &Output, waiting: bool) {
        let entry = self.output_vblank_phase.entry(output.name()).or_default();
        if waiting && !entry.waiting_vblank {
            entry.frame_seq = entry.frame_seq.wrapping_add(1);
        }
        entry.waiting_vblank = waiting;
    }

    /// Return the DRM `VBlank` phase of the output showing `surface`, or `None` when `surface` has an
    /// active resize transaction/transition or does not belong to a mapped window (`#521`).
    pub fn output_vblank_phase_for_surface(&self, surface: &WlSurface) -> Option<OutputVblankPhase> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let managed = self.windows.iter().find(|m| m.window.wl_surface().is_some_and(|s| s.id() == root.id()))?;
        if managed.pending_tile_loc.is_some() || managed.transition.is_some() {
            return None;
        }
        let output = self.outputs.iter().find(|o| self.window_belongs_to_output(&managed.window, o))?;
        self.output_vblank_phase.get(&output.name()).copied()
    }

    fn send_frame_to_window(&self, window: &Window) {
        let Some(output) = self.outputs.first() else {
            return;
        };
        let time = self.start_time.elapsed();
        window.send_frame(output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }

    /// Release any queued `wp_fifo_v1` barrier and due `wp_commit_timing_v1` timers on `root`
    /// and all subsurfaces beneath it. Returns `true` when at least one blocked commit was released
    /// so the backend schedules a follow-up redraw immediately.
    #[must_use]
    pub fn release_surface_frame_barriers(root: &WlSurface, now: Timestamp) -> bool {
        let mut released = false;
        with_surface_tree_downward(
            root,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |_, states, ()| {
                if let Some(barrier) = states.cached_state.get::<FifoBarrierCachedState>().current().barrier.take() {
                    barrier.signal();
                    released = true;
                }
                if let Some(timer_cell) = states.data_map.get::<CommitTimerBarrierStateUserData>()
                    && let Ok(mut timer) = timer_cell.lock()
                    && timer.signal_until(now)
                {
                    released = true;
                }
            },
            |_, _, ()| true,
        );
        released
    }

    /// Gently tick pending `wl_surface.frame` callbacks and release `wp_fifo_v1` / `wp_commit_timing_v1`
    /// barriers for off-workspace (non-minimised) windows on `output` so background GTK 4 / Wine / Vulkan /
    /// Electron apps never deadlock waiting on `VSync` while on an inactive workspace (`GE-Proton#1120` class).
    #[must_use]
    pub fn send_background_frames(&self, output: &Output, time: Duration) -> bool {
        let bg_throttle = Some(Duration::from_millis(120));
        let now: Timestamp = Clock::<Monotonic>::new().now().into();
        let mut released = false;
        for managed in &self.windows {
            if managed.minimised || self.space.elements().any(|w| *w == managed.window) {
                continue;
            }
            if let Some(surface) = managed.window.wl_surface()
                && Self::release_surface_frame_barriers(&surface, now)
            {
                released = true;
            }
            managed.window.send_frame(output, time, bg_throttle, |_, _| Some(output.clone()));
        }
        released
    }

    /// Deliver a pointer click directly to a window on ANY workspace (active or background) at window-local
    /// logical coordinates `(x, y)` without moving the visible cursor, raising windows, or switching workspaces.
    ///
    /// # Errors
    /// Returns an error if the session is locked, the window is unknown, or no pointer/surface is available.
    pub fn send_window_click(&mut self, handle: &str, x: f64, y: f64, button: u32) -> Result<(), String> {
        if self.is_locked() {
            return Err("session is locked".to_owned());
        }
        let window =
            self.find_window_by_handle(handle).ok_or_else(|| format!("unknown window '{handle}'"))?.window.clone();
        let geo_loc = window.geometry().loc;
        let query_pt: Point<f64, Logical> = (x + f64::from(geo_loc.x), y + f64::from(geo_loc.y)).into();
        let target_under = window
            .surface_under(query_pt, WindowSurfaceType::ALL)
            .map(|(s, loc)| (s, loc.to_f64()))
            .or_else(|| window.wl_surface().map(|s| (s.into_owned(), (0.0, 0.0).into())))
            .ok_or_else(|| format!("window '{handle}' has no Wayland surface"))?;
        let Some(pointer) = self.seat.get_pointer() else {
            return Err("compositor seat has no pointer".to_owned());
        };
        let saved_pos = self.pointer_location;
        let saved_under = crate::backend::surface_under(self, saved_pos);
        let time = InputTime::now();
        let s1 = SERIAL_COUNTER.next_serial();
        let s2 = SERIAL_COUNTER.next_serial();
        let s3 = SERIAL_COUNTER.next_serial();
        let s4 = SERIAL_COUNTER.next_serial();
        pointer.motion(self, Some(target_under), &MotionEvent { location: query_pt, serial: s1, time });
        pointer.frame(self);
        pointer.button(self, &ButtonEvent { button, state: ButtonState::Pressed, serial: s2, time });
        pointer.frame(self);
        pointer.button(self, &ButtonEvent { button, state: ButtonState::Released, serial: s3, time });
        pointer.frame(self);
        // Restore pointer focus to whatever surface the user's real cursor is actually over.
        pointer.motion(self, saved_under, &MotionEvent { location: saved_pos, serial: s4, time });
        pointer.frame(self);
        self.send_frame_to_window(&window);
        self.needs_redraw = true;
        Ok(())
    }

    fn focus_target_for_window(window: &Window) -> Option<crate::handlers::KeyboardFocusTarget> {
        if let Some(x11) = window.x11_surface() {
            Some(x11.clone().into())
        } else {
            window.wl_surface().map(|s| crate::handlers::KeyboardFocusTarget::Wayland(s.into_owned()))
        }
    }

    fn modifier_evdev_code(name: &str) -> Option<u32> {
        match name.trim().to_ascii_lowercase().as_str() {
            "shift" | "lshift" => Some(42),
            "rshift" => Some(54),
            "ctrl" | "control" | "lctrl" => Some(29),
            "rctrl" => Some(97),
            "alt" | "lalt" => Some(56),
            "ralt" => Some(100),
            "super" | "meta" | "logo" | "lsuper" => Some(125),
            _ => None,
        }
    }

    /// Deliver one evdev key press+release (with optional modifiers) directly to a window on ANY workspace
    /// without switching workspaces or moving windows, restoring previous keyboard focus immediately after.
    ///
    /// # Errors
    /// Returns an error if the session is locked, the window is unknown, or no keyboard/target is available.
    pub fn send_window_key(&mut self, handle: &str, keycode: u32, modifiers: &[String]) -> Result<(), String> {
        if self.is_locked() {
            return Err("session is locked".to_owned());
        }
        let window =
            self.find_window_by_handle(handle).ok_or_else(|| format!("unknown window '{handle}'"))?.window.clone();
        let target_focus = Self::focus_target_for_window(&window)
            .ok_or_else(|| format!("window '{handle}' has no keyboard target"))?;
        let Some(keyboard) = self.seat.get_keyboard() else {
            return Err("compositor seat has no keyboard".to_owned());
        };
        let mod_codes: Vec<u32> = modifiers.iter().filter_map(|m| Self::modifier_evdev_code(m)).collect();
        let saved_focus = keyboard.current_focus();
        let mut time = InputTime::now();
        keyboard.set_focus(self, Some(target_focus), SERIAL_COUNTER.next_serial());
        for &mc in &mod_codes {
            keyboard.input::<(), _>(
                self,
                Keycode::new(mc + 8),
                KeyState::Pressed,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
            time = later(time, Duration::from_millis(1));
        }
        keyboard.input::<(), _>(
            self,
            Keycode::new(keycode + 8),
            KeyState::Pressed,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
        time = later(time, Duration::from_millis(1));
        keyboard.input::<(), _>(
            self,
            Keycode::new(keycode + 8),
            KeyState::Released,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
        time = later(time, Duration::from_millis(1));
        for &mc in mod_codes.iter().rev() {
            keyboard.input::<(), _>(
                self,
                Keycode::new(mc + 8),
                KeyState::Released,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
            time = later(time, Duration::from_millis(1));
        }
        keyboard.set_focus(self, saved_focus, SERIAL_COUNTER.next_serial());
        self.send_frame_to_window(&window);
        self.needs_redraw = true;
        Ok(())
    }

    /// Type ASCII printable text, newlines, and tabs directly into a window on ANY workspace without
    /// switching workspaces or disturbing the active window.
    ///
    /// # Errors
    /// Returns an error if the session is locked, the window is unknown, or no keyboard/target is available.
    pub fn send_window_type(&mut self, handle: &str, text: &str) -> Result<(), String> {
        if self.is_locked() {
            return Err("session is locked".to_owned());
        }
        let window =
            self.find_window_by_handle(handle).ok_or_else(|| format!("unknown window '{handle}'"))?.window.clone();
        let target_focus = Self::focus_target_for_window(&window)
            .ok_or_else(|| format!("window '{handle}' has no keyboard target"))?;
        let Some(keyboard) = self.seat.get_keyboard() else {
            return Err("compositor seat has no keyboard".to_owned());
        };
        let saved_focus = keyboard.current_focus();
        let mut time = InputTime::now();
        keyboard.set_focus(self, Some(target_focus), SERIAL_COUNTER.next_serial());
        for ch in text.chars() {
            if let Some((evdev_code, shift)) = ascii_char_to_evdev(ch) {
                if shift {
                    keyboard.input::<(), _>(
                        self,
                        Keycode::new(42 + 8),
                        KeyState::Pressed,
                        SERIAL_COUNTER.next_serial(),
                        time,
                        |_, _, _| FilterResult::Forward,
                    );
                    time = later(time, Duration::from_millis(1));
                }
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(evdev_code + 8),
                    KeyState::Pressed,
                    SERIAL_COUNTER.next_serial(),
                    time,
                    |_, _, _| FilterResult::Forward,
                );
                time = later(time, Duration::from_millis(1));
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(evdev_code + 8),
                    KeyState::Released,
                    SERIAL_COUNTER.next_serial(),
                    time,
                    |_, _, _| FilterResult::Forward,
                );
                time = later(time, Duration::from_millis(1));
                if shift {
                    keyboard.input::<(), _>(
                        self,
                        Keycode::new(42 + 8),
                        KeyState::Released,
                        SERIAL_COUNTER.next_serial(),
                        time,
                        |_, _, _| FilterResult::Forward,
                    );
                    time = later(time, Duration::from_millis(1));
                }
            }
        }
        keyboard.set_focus(self, saved_focus, SERIAL_COUNTER.next_serial());
        self.send_frame_to_window(&window);
        self.needs_redraw = true;
        Ok(())
    }

    /// Dispatch one XKB keycode transition through the live compositor shortcut and client keyboard pipeline.
    ///
    /// Shared by physical input (`allow_vt_switch = true`) and IPC `InjectKey` (`allow_vt_switch = false`).
    pub fn dispatch_keyboard_key(
        &mut self,
        keycode: Keycode,
        key_state: KeyState,
        time: InputTime,
        allow_vt_switch: bool,
        mut on_vt_switch: impl FnMut(i32),
    ) {
        self.use_own_keymap();
        if key_state == KeyState::Pressed {
            self.last_input_was_touch = false;
            self.note_key_press();
            self.sync_touch_osk();
        }
        let prefs = self.input_prefs.clone();
        let filtered =
            self.a11y_keys.process(keycode.raw(), key_state == KeyState::Pressed, Instant::now(), time, &prefs);
        if let Some(delay) = filtered.arm_slow_timer {
            let _ = self.loop_handle.insert_source(Timer::from_duration(delay), move |_, &mut (), comp| {
                let prefs = comp.input_prefs.clone();
                let (ready, next) = comp.a11y_keys.poll_slow_keys(Instant::now(), &prefs);
                for (kc, pressed, ts) in ready {
                    let st = if pressed { KeyState::Pressed } else { KeyState::Released };
                    comp.dispatch_keyboard_key_raw(Keycode::new(kc), st, ts, false, |_| {});
                }
                if let Some(wait) = next { TimeoutAction::ToDuration(wait) } else { TimeoutAction::Drop }
            });
        }
        for (kc, pressed) in filtered.emit {
            let st = if pressed { KeyState::Pressed } else { KeyState::Released };
            self.dispatch_keyboard_key_raw(Keycode::new(kc), st, time, allow_vt_switch, &mut on_vt_switch);
        }
    }

    fn modifiers_from_state(mods: &smithay::input::keyboard::ModifiersState) -> Modifiers {
        let mut m = Modifiers::NONE;
        if mods.logo {
            m |= Modifiers::SUPER;
        }
        if mods.ctrl {
            m |= Modifiers::CTRL;
        }
        if mods.alt {
            m |= Modifiers::ALT;
        }
        if mods.shift {
            m |= Modifiers::SHIFT;
        }
        m
    }

    fn try_locked_power_button(&self, m: Modifiers, name: &str, raw_name: Option<&str>) -> bool {
        let is_power_key = name.eq_ignore_ascii_case("XF86PowerOff")
            || raw_name.is_some_and(|raw| raw.eq_ignore_ascii_case("XF86PowerOff"));
        if self.is_locked() && m == Modifiers::NONE && is_power_key {
            self.spawn_client(&["neodesk".to_owned(), "power-button".to_owned(), "--locked".to_owned()]);
            return true;
        }
        false
    }

    pub(crate) fn dispatch_keyboard_key_raw(
        &mut self,
        keycode: Keycode,
        key_state: KeyState,
        time: InputTime,
        allow_vt_switch: bool,
        mut on_vt_switch: impl FnMut(i32),
    ) {
        if self.key_waits((keycode, key_state, time)) {
            return;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let kept = self.kept_keys.remove(&keycode) && key_state == KeyState::Released;
        if key_state == KeyState::Released {
            self.injected_keys.remove(&keycode); // whoever pressed it
        }
        let (mut cancel_drag, mut switch_now) = (false, false);
        let taken = keyboard.input::<(), _>(self, keycode, key_state, serial, time, |comp, mods, keysym| {
            let sym = keysym.modified_sym();
            let name = smithay::input::keyboard::xkb::keysym_get_name(sym);
            let raw_name = keysym.raw_syms().first().map(|&s| smithay::input::keyboard::xkb::keysym_get_name(s));
            let m = Self::modifiers_from_state(mods);
            if allow_vt_switch
                && key_state == KeyState::Pressed
                && let Some(vt) = crate::drm::parse_vt_switch_keysym(m, &name)
                    .or_else(|| raw_name.as_deref().and_then(|r| crate::drm::parse_vt_switch_keysym(m, r)))
            {
                on_vt_switch(vt);
                return FilterResult::Intercept(());
            }
            let is_super_key = name.eq_ignore_ascii_case("Super_L") || name.eq_ignore_ascii_case("Super_R");
            let is_shift_key = name.eq_ignore_ascii_case("Shift_L") || name.eq_ignore_ascii_case("Shift_R");
            if is_shift_key {
                comp.set_shift_held(key_state == KeyState::Pressed);
            }
            let switcher_goes_on = comp.switcher_goes_on();
            if switcher_goes_on {
                comp.key_reaches_the_switcher(key_state, m);
            }
            if key_state == KeyState::Pressed {
                if comp.try_locked_power_button(m, &name, raw_name.as_deref()) {
                    return FilterResult::Intercept(());
                }
                if !comp.is_locked() && name.eq_ignore_ascii_case("Escape") {
                    comp.emit_event(&Event::EscapePressed);
                    if comp.dragging.is_some() {
                        cancel_drag = true; // and nothing else: the app would close a dialog, for example
                        return FilterResult::Intercept(());
                    }
                    if comp.switching.is_some() && !switcher_goes_on {
                        comp.cancel_window_switching();
                        return FilterResult::Intercept(());
                    }
                }
                if is_super_key {
                    comp.super_chord_dirty = false;
                } else if mods.logo {
                    comp.super_chord_dirty = true;
                }
                if comp.try_shortcut(m, &name, false)
                    || raw_name.as_deref().is_some_and(|raw| raw != name && comp.try_shortcut(m, raw, false))
                {
                    return FilterResult::Intercept(());
                }
                if mods.logo && !is_super_key && !comp.is_locked() {
                    let mut chord = m.tokens().join("+");
                    chord.push('+');
                    chord.push_str(raw_name.as_deref().unwrap_or(&name));
                    crate::log_line(&format!("no shortcut bound to {chord}"));
                }
                if comp.switching.is_some() && !sym.is_modifier_key() {
                    if !comp.switcher_has_keyboard() {
                        return FilterResult::Intercept(()); // meant for the switcher, not for the app being left
                    }
                    comp.hand_over_window_switching();
                }
            } else if !switcher_goes_on && comp.switching.as_ref().is_some_and(|s| s.is_let_go(m)) {
                switch_now = true;
                comp.drop_keyboard_focus();
            } else if !switcher_goes_on && is_super_key && !comp.super_chord_dirty {
                let tap_mods = m | Modifiers::SUPER;
                let _ = comp.try_shortcut(tap_mods, &name, true)
                    || (name.eq_ignore_ascii_case("Super_R") && comp.try_shortcut(tap_mods, "Super_L", true));
            }
            // A release goes where its press went: an app that is not told about it thinks that the key is held (#424)
            if kept { FilterResult::Intercept(()) } else { FilterResult::Forward }
        });
        if taken.is_some() && key_state == KeyState::Pressed {
            self.kept_keys.insert(keycode);
        }
        if cancel_drag {
            self.cancel_drag(serial, time);
        }
        if switch_now {
            self.finish_window_switching();
        }
    }

    /// Inject a system-wide Linux evdev key press or release into the live compositor keyboard pipeline
    /// (shortcuts, media/volume keys, and focused native Wayland/XWayland clients). Refused while locked, except for
    /// the release of a key pressed before. A key that the program `from` has not released when it ends is released
    /// then.
    ///
    /// # Errors
    /// Returns an error if the session is locked, the evdev keycode is out of range, or the seat has no keyboard.
    pub fn inject_key(&mut self, keycode: u32, pressed: bool, from: Option<Pid>) -> Result<(), String> {
        if keycode == 0 || keycode > 767 {
            return Err(format!("invalid evdev keycode {keycode}"));
        }
        let key = Keycode::new(keycode + 8);
        if self.is_locked() && (pressed || !self.injected_keys.contains_key(&key)) {
            return Err("session is locked".to_owned());
        }
        if self.seat.get_keyboard().is_none() {
            return Err("compositor seat has no keyboard".to_owned());
        }
        self.notify_user_activity();
        let time = InputTime::now();
        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
        let held = self.seat.get_keyboard().is_some_and(|keyboard| keyboard.pressed_keys().contains(&key));
        self.dispatch_keyboard_key(key, state, time, false, |_| {});
        if pressed
            && !held
            && let Some(from) = from
        {
            self.hold_until_program_ends(key, from);
        }
        if let Some(addr) = self.focused_window_address()
            && let Some(window) = self.find_window_by_handle(&addr).map(|w| w.window.clone())
        {
            self.send_frame_to_window(&window);
        }
        self.needs_redraw = true;
        Ok(())
    }

    /// Release `key` when the program `from`, which holds it down, ends without doing so.
    fn hold_until_program_ends(&mut self, key: Keycode, from: Pid) {
        let watched = self.injected_keys.values().any(|&program| program == from);
        self.injected_keys.insert(key, from);
        if watched {
            return;
        }
        let ended = pidfd_open(from, PidfdFlags::NONBLOCK).map(|program| {
            self.loop_handle.insert_source(Generic::new(program, Interest::READ, Poll::Level), move |_, _, comp| {
                comp.release_keys_of(from);
                Ok(PostAction::Remove)
            })
        });
        if !matches!(ended, Ok(Ok(_))) {
            self.release_keys_of(from); // it has ended already
        }
    }

    fn release_keys_of(&mut self, program: Pid) {
        let left: Vec<Keycode> =
            self.injected_keys.iter().filter(|&(_, &by)| by == program).map(|(&key, _)| key).collect();
        for key in left {
            self.dispatch_keyboard_key(key, KeyState::Released, InputTime::now(), false, |_| {});
        }
    }

    /// Inject one Unicode scalar value into the currently focused window (evdev for ASCII/Enter/Tab,
    /// `zwp_text_input_v3` `commit_string` for non-ASCII characters). Refused while locked.
    ///
    /// # Errors
    /// Returns an error if the session is locked, `codepoint` is invalid/NUL, or the seat has no keyboard.
    pub fn inject_unicode(&mut self, codepoint: u32) -> Result<(), String> {
        if self.is_locked() {
            return Err("session is locked".to_owned());
        }
        let ch = char::from_u32(codepoint)
            .filter(|&c| c != '\0')
            .ok_or_else(|| format!("invalid unicode scalar U+{codepoint:04X}"))?;
        let Some(keyboard) = self.seat.get_keyboard() else {
            return Err("compositor seat has no keyboard".to_owned());
        };
        self.notify_user_activity();
        if let Some((evdev_code, shift)) = ascii_char_to_evdev(ch) {
            let mut time = InputTime::now();
            if shift {
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(42 + 8),
                    KeyState::Pressed,
                    SERIAL_COUNTER.next_serial(),
                    time,
                    |_, _, _| FilterResult::Forward,
                );
                time = later(time, Duration::from_millis(1));
            }
            keyboard.input::<(), _>(
                self,
                Keycode::new(evdev_code + 8),
                KeyState::Pressed,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
            time = later(time, Duration::from_millis(1));
            keyboard.input::<(), _>(
                self,
                Keycode::new(evdev_code + 8),
                KeyState::Released,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
            time = later(time, Duration::from_millis(1));
            if shift {
                keyboard.input::<(), _>(
                    self,
                    Keycode::new(42 + 8),
                    KeyState::Released,
                    SERIAL_COUNTER.next_serial(),
                    time,
                    |_, _, _| FilterResult::Forward,
                );
            }
        } else {
            let text = ch.to_string();
            let mut committed = false;
            self.seat.text_input().with_active_text_input(|ti, _| {
                ti.commit_string(Some(text.clone()));
                committed = true;
            });
            if committed {
                self.seat.text_input().done(false);
            } else {
                self.inject_unicode_via_xkb(&keyboard, codepoint);
            }
        }
        if let Some(addr) = self.focused_window_address()
            && let Some(window) = self.find_window_by_handle(&addr).map(|w| w.window.clone())
        {
            self.send_frame_to_window(&window);
        }
        self.needs_redraw = true;
        Ok(())
    }

    /// Fallback Unicode injection using a transient single-key XKB keymap (`U{codepoint:04X}`)
    /// for clients without an active `zwp_text_input_v3` IME session (GTK 4 without IME,
    /// terminals, browsers, Qt/Electron, Wine).
    fn inject_unicode_via_xkb(&mut self, keyboard: &smithay::input::keyboard::KeyboardHandle<Self>, codepoint: u32) {
        let keymap = format!(
            "xkb_keymap {{\n\
             xkb_keycodes \"neodesk_unicode\" {{\n\
               minimum = 8;\n\
               maximum = 255;\n\
               <K240> = 248;\n\
             }};\n\
             xkb_types \"neodesk_unicode\" {{\n\
               type \"ONE_LEVEL\" {{ modifiers = none; }};\n\
             }};\n\
             xkb_compatibility \"neodesk_unicode\" {{}};\n\
             xkb_symbols \"neodesk_unicode\" {{\n\
               key <K240> {{ [ U{codepoint:04X} ] }};\n\
             }};\n\
             }};\n"
        );
        if keyboard.set_keymap_from_string(self, keymap).is_ok() {
            let mut time = InputTime::now();
            keyboard.input::<(), _>(
                self,
                Keycode::new(248),
                KeyState::Pressed,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
            time = later(time, Duration::from_millis(1));
            keyboard.input::<(), _>(
                self,
                Keycode::new(248),
                KeyState::Released,
                SERIAL_COUNTER.next_serial(),
                time,
                |_, _, _| FilterResult::Forward,
            );
            self.apply_keyboard_prefs();
        }
    }

    /// Live-reload `[compositor]` settings, input/touchpad preferences, visual effects, and `shortcuts.toml`
    /// without restarting the compositor.
    fn reload_config(&mut self) -> Reply {
        if let Ok(loaded) = ShortcutSet::load_or_default(&self.shortcuts_path) {
            self.shortcuts = loaded;
        }
        let next_input = crate::input_prefs::InputPreferences::load_or_default();
        if next_input != self.input_prefs {
            let kb_changed = next_input.repeat_rate != self.input_prefs.repeat_rate
                || next_input.repeat_delay != self.input_prefs.repeat_delay
                || next_input.kb_layout != self.input_prefs.kb_layout
                || next_input.kb_options != self.input_prefs.kb_options;
            let a11y_changed = next_input.sticky_keys != self.input_prefs.sticky_keys
                || next_input.slow_keys != self.input_prefs.slow_keys
                || next_input.bounce_keys != self.input_prefs.bounce_keys;
            self.input_prefs = next_input;
            if !self.input_prefs.smooth_scroll {
                self.smooth_scroller.cancel();
            }
            if a11y_changed {
                let releases = self.a11y_keys.reset();
                let ts = InputTime::now();
                for (kc, pressed) in releases {
                    let st = if pressed { KeyState::Pressed } else { KeyState::Released };
                    self.dispatch_keyboard_key_raw(Keycode::new(kc), st, ts, false, |_| {});
                }
            }
            self.input_generation = self.input_generation.wrapping_add(1);
            if kb_changed {
                self.apply_keyboard_prefs();
            }
            self.sync_touch_osk();
        }
        match paths::resolve().ok().map(|dirs| config::load(&dirs.config_file())) {
            Some(Ok(cfg)) => {
                self.gaps = crate::layout::Gaps::from_config(&cfg);
                self.effects = EffectsState::from_config(&cfg);
                if self.cursor_theme != cfg.compositor.cursor_theme || self.cursor_size != cfg.compositor.cursor_size {
                    self.cursor_theme = cfg.compositor.cursor_theme;
                    self.cursor_size = cfg.compositor.cursor_size;
                    self.cursor_generation = self.cursor_generation.wrapping_add(1);
                }
                self.set_game_mode(cfg.compositor.game_mode);
                self.relayout_workspace();
                self.needs_redraw = true;
                Reply::Ok
            }
            Some(Err(err)) => Reply::Error { message: err.to_string() },
            None => Reply::Ok,
        }
    }

    /// Push updated XKB layout, options, and repeat rate/delay to the active seat keyboard.
    fn apply_keyboard_prefs(&mut self) {
        let Some(kbd) = self.seat.get_keyboard() else {
            return;
        };
        self.own_keymap = None;
        kbd.change_repeat_info(self.input_prefs.repeat_rate, self.input_prefs.repeat_delay);
        let layout = self.input_prefs.kb_layout.clone();
        let options = (!self.input_prefs.kb_options.is_empty()).then(|| self.input_prefs.kb_options.clone());
        let xkb = smithay::input::keyboard::XkbConfig { layout: &layout, options, ..Default::default() };
        if let Err(err) = kbd.set_xkb_config(self, xkb) {
            crate::log_line(&format!("failed applying XKB config (layout='{layout}'): {err}"));
        }
    }

    /// Step the active workspace on the focused monitor by `delta` (`-1` or `+1`, clamped to `1..=9`).
    pub fn step_workspace(&mut self, delta: i32) {
        let current = self.active_workspace.parse::<i32>().unwrap_or(1);
        let next = (current + delta).clamp(1, 9);
        if next != current {
            self.switch_workspace(&next.to_string());
        }
    }

    /// Spawn a whitespace-separated desktop action command (e.g. `"neodesk dock"`, `"neodesk keyboard show"`).
    pub fn spawn_action(&self, command: &str) {
        let argv: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
        if !argv.is_empty() {
            self.spawn_client(&argv);
        }
    }

    /// Automatically show or hide the Wayland On-Screen Keyboard when a touchscreen tap activates or leaves
    /// a client `zwp_text_input_v3` text field (and hide immediately if a physical keyboard key is pressed).
    pub fn sync_touch_osk(&mut self) {
        if self.is_locked() {
            return;
        }
        let mut active_text_input = false;
        self.seat.text_input().with_active_text_input(|_, _| {
            active_text_input = true;
        });
        if self.input_prefs.touch_auto_osk && self.last_input_was_touch && active_text_input && !self.osk_auto_shown {
            self.osk_auto_shown = true;
            self.spawn_action("neodesk keyboard open");
        } else if self.osk_auto_shown
            && (!self.input_prefs.touch_auto_osk || !active_text_input || !self.last_input_was_touch)
        {
            self.osk_auto_shown = false;
            self.spawn_action("neodesk keyboard close");
        }
    }

    /// Snapshot all connected outputs (enabled and disabled) as [`WireMonitor`] records.
    #[must_use]
    pub fn wire_monitors(&self) -> Vec<WireMonitor> {
        let primary_name = self.primary_output_name();
        let to_wire = |output: &Output, enabled: bool| -> WireMonitor {
            let name = output.name();
            let meta = self.output_meta.get(&name);
            let mode =
                output.current_mode().unwrap_or(OutputMode { size: FALLBACK_OUTPUT_SIZE.into(), refresh: 60_000 });
            let loc = output.current_location();
            let transform = transform_to_i64(output.current_transform());
            let refresh_hz = f64::from(mode.refresh) / 1000.0;
            let wire_mode = WireMode { width: i64::from(mode.size.w), height: i64::from(mode.size.h), refresh_hz };
            let available_modes = meta
                .map(|m| m.available_modes.clone())
                .filter(|modes| !modes.is_empty())
                .unwrap_or_else(|| vec![wire_mode]);
            let description = meta.map_or_else(|| output.description(), |m| m.description.clone());
            WireMonitor {
                name: name.clone(),
                description,
                mode: wire_mode,
                available_modes,
                x: i64::from(loc.x),
                y: i64::from(loc.y),
                scale: meta
                    .and_then(|m| m.independent_scale)
                    .unwrap_or_else(|| output.current_scale().fractional_scale()),
                transform,
                focused: enabled && self.focused_output_name.as_deref() == Some(name.as_str()),
                enabled,
                vrr: self.protocols.vrr_for(&name),
                mirror_of: meta.and_then(|m| m.mirror_of.clone()),
                primary: enabled && primary_name.as_deref() == Some(name.as_str()),
                power: !self.protocols.is_output_powered_off(&name),
                panels_covered: self.panels_are_covered(output),
            }
        };
        let mut out: Vec<WireMonitor> = self.outputs.iter().map(|o| to_wire(o, true)).collect();
        let mut disabled: Vec<(&String, &DisabledOutput)> = self.disabled_outputs.iter().collect();
        disabled.sort_by_key(|(a, _)| *a);
        for (_, entry) in disabled {
            out.push(to_wire(&entry.output, false));
        }
        out
    }

    /// Whether the session is currently locked.
    #[must_use]
    pub const fn is_locked(&self) -> bool {
        matches!(self.lock_status, SessionLockState::Locked)
    }

    pub(crate) fn client_pid_for(&self, m: &ManagedWindow) -> Option<u32> {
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
        let floating = self.window_is_floating_child(m);
        // Waydroid's Wayland subsurface bbox lags behind compositor tiling and carries a +12 px
        // decoration outset until `am task resize` completes; report the authoritative compositor
        // tile rect for tiled `waydroid.*` windows so desktop sync never drifts (`H272`).
        let frame = if !floating && !m.fullscreen && m.app_id().starts_with("waydroid.") {
            m.pending_tile_loc
                .map(|p| Rectangle::new(p.location, p.size))
                .or(m.tile_rect)
                .or_else(|| self.space.element_geometry(&m.window))
                .or(m.last_frame)
        } else {
            self.space.element_geometry(&m.window).or(m.last_frame)
        };
        let monitor = self.monitor_of_workspace(&m.workspace);
        let mut wire = m.to_wire(pid, monitor, frame);
        wire.floating = floating;
        wire.blocked = self.modal_dialog_of(m).is_some_and(|dialog| self.windows[dialog].is_visible());
        wire.auxiliary = m.is_auxiliary_tiny();
        wire
    }

    /// Record where every window on screen is, before any of them leaves it.
    fn remember_frames(&mut self) {
        for managed in &mut self.windows {
            if let Some(frame) = self.space.element_geometry(&managed.window) {
                managed.last_frame = Some(frame);
            }
        }
    }

    /// Snapshot every shown and occupied workspace sorted numerically. A workspace is `active` while a monitor
    /// shows it (each monitor shows one); the reply's own `active` names the focused monitor's.
    #[must_use]
    pub fn wire_workspaces(&self) -> Vec<WireWorkspace> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        counts.insert(self.active_workspace.clone(), 0);
        for shown in self.output_workspaces.values() {
            counts.entry(shown.clone()).or_insert(0);
        }
        for m in &self.windows {
            if m.is_visible() && !m.workspace.starts_with("special:") {
                *counts.entry(m.workspace.clone()).or_insert(0) += 1;
            }
        }
        let mut list: Vec<WireWorkspace> = counts
            .into_iter()
            .enumerate()
            .map(|(idx, (name, windows))| {
                let id = name.parse::<i64>().unwrap_or_else(|_| -(i64::try_from(idx + 1).unwrap_or(1)));
                let shown_on = self.output_showing(&name);
                let active = shown_on.is_some();
                let monitor = shown_on.map_or_default(|o| o.name());
                let urgent = self.urgent_workspaces.contains(&name);
                WireWorkspace { active, id, monitor, name, windows, urgent }
            })
            .collect();
        list.sort_by_key(|w| w.id);
        list
    }

    /// Snapshot the currently focused visible window on the active workspace, if any.
    #[must_use]
    pub fn active_wire_window(&self) -> Option<WireWindow> {
        self.windows
            .iter()
            .filter(|m| m.is_visible() && m.workspace == self.active_workspace)
            .max_by_key(|m| m.focus_rank)
            .map(|m| self.wire_window_for(m))
    }

    /// Snap a window to a zone of the usable work area, expressed as tiling: the window takes that edge's
    /// half of the workspace tree and the other windows keep their layout in the other half. The requested
    /// `floating` flag is accepted for protocol compatibility; windows never float.
    pub fn snap_window_by_address(
        &mut self,
        address: &str,
        _floating: bool,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        self.set_fullscreen(idx, false);
        let workspace = self.windows[idx].workspace.clone();
        if workspace != self.active_workspace {
            self.switch_workspace(&workspace);
        }
        let area = self.workspace_area(&workspace);
        let full =
            width * 100 >= area.size.w * SNAP_FULL_SIDE_PERCENT && height * 100 >= area.size.h * SNAP_FULL_SIDE_PERCENT;
        if !full {
            let centre_x = x + width / 2;
            let centre_y = y + height / 2;
            let area_centre_x = area.loc.x + area.size.w / 2;
            let area_centre_y = area.loc.y + area.size.h / 2;
            let (side_by_side, first) = if height * 100 >= area.size.h * SNAP_FULL_SIDE_PERCENT {
                (true, centre_x < area_centre_x)
            } else if width * 100 >= area.size.w * SNAP_FULL_SIDE_PERCENT {
                (false, centre_y < area_centre_y)
            } else {
                // A corner zone takes its horizontal half; the tree has no quarter cell of its own.
                (true, centre_x < area_centre_x)
            };
            let tree = self.dwindle.entry(workspace).or_default();
            crate::layout::place_at_edge(tree, address, side_by_side, first);
        }
        self.focus_window_by_address(address)
    }

    /// Snapshot all mapped managed windows ordered most-recently-focused first.
    #[must_use]
    pub fn wire_windows(&self) -> Vec<WireWindow> {
        let mut sorted: Vec<&ManagedWindow> = self.windows.iter().filter(|m| !m.is_unmapped()).collect();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.focus_rank));
        sorted.into_iter().map(|m| self.wire_window_for(m)).collect()
    }

    /// Focus a window by address, switching workspaces or restoring it if minimised.
    /// Mark a background workspace as demanding attention (e.g. a link opened in Chrome on another
    /// workspace, or an urgent/dialog window spawned elsewhere) without yanking focus away.
    pub fn mark_workspace_urgent(&mut self, workspace: &str) {
        if workspace.is_empty() || workspace == self.active_workspace || workspace.starts_with(SCRATCHPAD_PREFIX) {
            return;
        }
        if self.urgent_workspaces.insert(workspace.to_owned()) {
            self.emit_event(&Event::WorkspaceUrgent { workspace: workspace.to_owned(), urgent: true });
            self.needs_redraw = true;
        }
    }

    /// Clear attention urgency on `workspace` once the user switches to or focuses it.
    pub fn clear_workspace_urgent(&mut self, workspace: &str) {
        if self.urgent_workspaces.remove(workspace) {
            self.emit_event(&Event::WorkspaceUrgent { workspace: workspace.to_owned(), urgent: false });
            self.needs_redraw = true;
        }
    }

    /// Toggle explicit floating vs tiled state on `address` (or the active focused window when `None`).
    pub fn toggle_floating_window(&mut self, address: Option<&str>) -> bool {
        let target_addr = address.map(str::to_owned).or_else(|| self.active_wire_window().map(|w| w.address));
        let Some(addr) = target_addr else {
            return false;
        };
        let Some(idx) = self.windows.iter().position(|w| w.address == addr) else {
            return false;
        };
        if self.windows[idx].fullscreen {
            return false;
        }
        let currently_floating = self.window_is_floating_child(&self.windows[idx]);
        let next = !currently_floating;
        self.windows[idx].user_floating = next;
        self.windows[idx].user_tiled = !next;
        if !next {
            self.windows[idx].floating_pos = None;
            self.windows[idx].floating_size = None;
        } else if let Some(frame) = self.space.element_geometry(&self.windows[idx].window) {
            let area = self.workspace_area(&self.windows[idx].workspace);
            if self.windows[idx].is_small_dialog_bounds() {
                self.windows[idx].floating_size = Some(frame.size);
            } else {
                let w = (frame.size.w.min(area.size.w * 3 / 4)).max(360);
                let h = (frame.size.h.min(area.size.h * 3 / 4)).max(240);
                self.windows[idx].floating_size = Some((w, h).into());
            }
            self.windows[idx].floating_pos = None; // center cleanly on toggle-to-float
            self.windows[idx].cascade = None;
        }
        self.relayout_workspace();
        self.needs_redraw = true;
        true
    }

    /// Focus a managed window by compositor handle (switching workspaces or restoring from minimised as needed).
    pub fn focus_window_by_address(&mut self, address: &str) -> bool {
        self.activate_window(address, true)
    }

    /// Make a window the active one because of its app and not because the user went there: it is new, or another one
    /// was closed. It doesn't get the keyboard while a part of the desktop has it to itself.
    pub(crate) fn focus_window_for_app(&mut self, address: &str) -> bool {
        let give_keyboard = !self.layer_keeps_keyboard();
        self.activate_window(address, give_keyboard)
    }

    /// Whether a part of the desktop, such as the launcher or a prompt for a password, has the keyboard to itself. It
    /// keeps it then: what the user types there must not end up in a window that happens to open.
    fn layer_keeps_keyboard(&mut self) -> bool {
        let Some(layer) = crate::backend::topmost_exclusive_layer(self) else { return false };
        if !self.is_locked()
            && let Some(keyboard) = self.seat.get_keyboard()
        {
            keyboard.set_focus(
                self,
                Some(crate::handlers::KeyboardFocusTarget::Wayland(layer)),
                SERIAL_COUNTER.next_serial(),
            );
        }
        true
    }

    fn activate_window(&mut self, address: &str, give_keyboard: bool) -> bool {
        let Some(mut idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        let target_ws = self.windows[idx].workspace.clone();
        if self.windows[idx].minimised {
            idx = self.bring_back_minimised(idx);
        } else if target_ws != self.active_workspace {
            if let Some(other_output) = self.output_showing(&target_ws) {
                self.focus_output(&other_output.name());
            } else {
                self.switch_workspace(&target_ws);
            }
        }
        self.clear_workspace_urgent(&target_ws);
        let front = self.with_modal_dialogs(idx);
        for &idx in &front {
            if self.windows[idx].minimised {
                self.bring_back_minimised(idx);
            }
        }
        idx = front.last().copied().unwrap_or(idx);
        for shown in front {
            let rank = self.bump_focus_rank();
            self.windows[shown].focus_rank = rank;
            let window = self.windows[shown].window.clone();
            if self.space.element_location(&window).is_some() {
                self.space.raise_element(&window, shown == idx);
            } else {
                let back = self.windows[shown].last_frame.map_or_else(Point::default, |frame| frame.loc);
                self.space.map_element(window, back, shown == idx);
            }
        }
        let window = self.windows[idx].window.clone();
        self.relayout_workspace();
        let wire = self.wire_window_for(&self.windows[idx]);
        self.apply_window_keyboard_focus(&window, give_keyboard);
        self.emit_event(&Event::ActiveWindowChanged {
            address: Some(wire.address),
            wm_class: Some(wire.wm_class),
            title: Some(wire.title),
            pid: wire.pid,
        });
        self.needs_redraw = true;
        true
    }

    /// Deliver Wayland keyboard focus and X11 `WM_TAKE_FOCUS` / `_NET_WM_STATE_FOCUSED` activation to
    /// `window` (supporting both native Wayland toplevels and `XWayland` X11 windows).
    fn apply_window_keyboard_focus(&mut self, window: &Window, give_keyboard: bool) {
        if self.is_locked() {
            return;
        }
        self.tell_active_window(Some(window));
        if let Some(x11) = window.x11_surface()
            && let Some(xwm) = &mut self.xwm
        {
            let _ = xwm.raise_window(x11);
        }
        if give_keyboard && let Some(keyboard) = self.seat.get_keyboard() {
            if let Some(x11) = window.x11_surface() {
                keyboard.set_focus(self, Some(x11.clone().into()), SERIAL_COUNTER.next_serial());
            } else if let Some(surface) = window.wl_surface() {
                keyboard.set_focus(
                    self,
                    Some(crate::handlers::KeyboardFocusTarget::Wayland(surface.into_owned())),
                    SERIAL_COUNTER.next_serial(),
                );
            }
        }
    }

    /// Tell every window whether it is the active one, also those that are minimised or on a workspace that isn't shown.
    ///
    /// A Windows app takes "active" as the sign that it is no longer minimised, so a hidden window must not be told so.
    fn tell_active_window(&self, active: Option<&Window>) {
        for managed in &self.windows {
            managed.window.set_activated(active == Some(&managed.window));
            if let Some(toplevel) = managed.window.toplevel()
                && toplevel.is_initial_configure_sent()
            {
                toplevel.send_pending_configure();
            }
        }
    }

    /// The window at `idx` and the dialogs that belong to it, their own ones included.
    fn with_dialogs(&self, idx: usize) -> Vec<usize> {
        let parents: Vec<_> = self.windows.iter().map(|m| self.parent_address_for_window(&m.window)).collect();
        let mut family = vec![idx];
        let mut next = 0;
        while let Some(&parent) = family.get(next) {
            let address = Some(&self.windows[parent].address);
            let dialogs = (0..parents.len()).filter(|i| parents[*i].as_ref() == address && !family.contains(i));
            family.extend(dialogs.collect::<Vec<_>>());
            next += 1;
        }
        family
    }

    /// The modal dialog that has to be answered before `managed` can be used; the one used last if there are more.
    fn modal_dialog_of(&self, managed: &ManagedWindow) -> Option<usize> {
        let dialogs = self.windows.iter().enumerate().filter(|(_, m)| {
            m.is_modal()
                && !m.is_unmapped()
                && self.parent_address_for_window(&m.window).as_ref() == Some(&managed.address)
        });
        dialogs.max_by_key(|(_, m)| m.focus_rank).map(|(dialog, _)| dialog)
    }

    /// The window at `idx`, the modal dialog that blocks it, the one that blocks that dialog, and so on: whoever goes to
    /// the first of them gets the last one.
    fn with_modal_dialogs(&self, idx: usize) -> Vec<usize> {
        let mut front = vec![idx];
        let mut last = idx;
        while let Some(dialog) = self.modal_dialog_of(&self.windows[last]).filter(|dialog| !front.contains(dialog)) {
            front.push(dialog);
            last = dialog;
        }
        front
    }

    /// Hide a window and its dialogs without closing them. The dock brings them back.
    pub fn minimise_window_by_address(&mut self, address: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        if !self.windows[idx].minimised {
            self.remember_frames();
            for idx in self.with_dialogs(idx) {
                let managed = &mut self.windows[idx];
                managed.minimised = true;
                self.space.unmap_elem(&managed.window);
                crate::xwayland::tell_minimised(&managed.window, true);
            }
            self.relayout_workspace();
            self.focus_top_on_active_workspace();
            self.sync_idle_inhibitors();
            self.needs_redraw = true;
        }
        true
    }

    /// The app of the window that `is_it` finds asks for it to be minimised.
    ///
    /// A fullscreen game asks when it loses the keyboard. If that was because its workspace went out of sight or the
    /// session was locked, the window stays there, and is back when the workspace is or after signing in.
    pub(crate) fn minimise_for_app(&mut self, is_it: impl Fn(&Window) -> bool) {
        if let Some(managed) = self.windows.iter().find(|m| is_it(&m.window))
            && self.output_showing(&managed.workspace).is_some()
            && !self.is_locked()
        {
            let address = managed.address.clone();
            self.minimise_window_by_address(&address);
        }
    }

    /// Bring the minimised window at `idx` onto the active workspace, with the window that it belongs to and all of that
    /// one's dialogs. The one of them that had the keyboard last is to get it.
    fn bring_back_minimised(&mut self, idx: usize) -> usize {
        let mut top = idx;
        for _ in 0..self.windows.len() {
            let parent = self.parent_address_for_window(&self.windows[top].window);
            match self.windows.iter().position(|m| m.minimised && Some(&m.address) == parent.as_ref()) {
                Some(parent) => top = parent,
                None => break,
            }
        }
        let family: Vec<usize> = self.with_dialogs(top).into_iter().filter(|i| self.windows[*i].minimised).collect();
        for &idx in &family {
            let managed = &mut self.windows[idx];
            managed.minimised = false;
            managed.workspace.clone_from(&self.active_workspace);
            crate::xwayland::tell_minimised(&managed.window, false);
        }
        self.sync_space();
        let shown = family.into_iter().filter(|i| self.windows[*i].is_visible());
        shown.max_by_key(|i| self.windows[*i].focus_rank).unwrap_or(idx)
    }

    /// Whether what the user types goes to a window, and not to the launcher, the bar, or another part of the desktop.
    fn window_has_keyboard(&self) -> bool {
        match self.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus()) {
            Some(crate::handlers::KeyboardFocusTarget::Wayland(surface)) => {
                get_role(&surface) != Some(LAYER_SURFACE_ROLE)
            }
            Some(crate::handlers::KeyboardFocusTarget::X11(_)) => true,
            None => false,
        }
    }

    /// An X11 app asks for one of its windows to become the active one, or to be shown again.
    ///
    /// It gets that when it is the active app, or when the user has just clicked something, such as its icon in the bar
    /// or a link. Otherwise it would take the keyboard from someone who is typing. The time in such a request doesn't
    /// tell, because Wine always sends 0.
    pub(crate) fn activate_for_x11_app(&mut self, surface: &X11Surface) {
        let Some(managed) = self.windows.iter().find(|m| m.window.x11_surface() == Some(surface)) else {
            return;
        };
        if self.is_locked() {
            return;
        }
        let address = managed.address.clone();
        if !managed.minimised && managed.workspace != self.active_workspace {
            let workspace = managed.workspace.clone();
            self.mark_workspace_urgent(&workspace);
            return;
        }
        let active = self.focused_window_address();
        let active = self.windows.iter().find(|m| Some(&m.address) == active.as_ref());
        let is_active_app = active.and_then(|m| self.client_pid_for(m)).is_some_and(|pid| Some(pid) == surface.pid());
        if is_active_app || self.user_just_asked() {
            self.focus_window_for_app(&address);
        }
    }

    /// The user presses a key, a real one or one of the on-screen keyboard: in a window they type, and what they clicked
    /// before that no longer lets an app take the keyboard.
    pub(crate) fn note_key_press(&mut self) {
        self.asked_at = (!self.window_has_keyboard()).then(Instant::now);
    }

    /// Whether the user has just clicked something or used a shortcut that may have led to what an app does now.
    fn user_just_asked(&self) -> bool {
        const JUST_NOW: Duration = Duration::from_secs(10);
        self.asked_at.is_some_and(|at| at.elapsed() <= JUST_NOW)
    }

    /// The X11 app with the window `surface` has grabbed the keyboard. It has it already if one of the X11 windows does.
    /// Otherwise the app is one that shows up without a window of its own, such as a menu for a shortcut.
    pub(crate) fn x11_app_grabs_keyboard(&mut self, surface: &WlSurface) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        if matches!(keyboard.current_focus(), Some(crate::handlers::KeyboardFocusTarget::X11(_)))
            || self.is_locked()
            || crate::backend::topmost_exclusive_layer(self).is_some()
        {
            return;
        }
        let window =
            self.space.elements().filter_map(|w| w.x11_surface()).find(|x| x.wl_surface().as_ref() == Some(surface));
        let Some(window) = window.cloned() else { return };
        if !window.is_override_redirect() {
            self.activate_for_x11_app(&window);
        } else if self.user_just_asked() {
            keyboard.set_focus(self, Some(window.into()), SERIAL_COUNTER.next_serial());
        }
    }

    /// Restore a minimised window back onto the active workspace and focus it.
    pub fn restore_window_by_address(&mut self, address: &str) -> bool {
        let Some(managed) = self.windows.iter_mut().find(|w| w.address == address) else {
            return false;
        };
        if !managed.minimised {
            managed.workspace.clone_from(&self.active_workspace);
        }
        self.focus_window_by_address(address)
    }

    /// Show `workspace` on the focused monitor: if another monitor already displays `workspace`, swap the two
    /// monitors' workspaces while keeping focus on the active monitor; otherwise show `workspace` on the active
    /// monitor and park its previous workspace in the background (keeping any open windows intact).
    pub fn switch_workspace(&mut self, workspace: &str) {
        self.switch_workspace_on(workspace, None);
    }

    /// Show `workspace` on `target_monitor` (or the focused monitor when `None`), swapping with any other monitor
    /// that currently displays `workspace`, or parking `target_monitor`'s previous workspace in the background.
    pub fn switch_workspace_on(&mut self, workspace: &str, target_monitor: Option<&str>) {
        let target_output = target_monitor
            .filter(|name| self.output_workspaces.contains_key(*name))
            .map(str::to_owned)
            .or_else(|| self.focused_output_name.clone())
            .or_else(|| self.outputs.first().map(Output::name));
        let Some(target_name) = target_output else {
            workspace.clone_into(&mut self.active_workspace);
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
            self.needs_redraw = true;
            return;
        };

        let current_ws =
            self.output_workspaces.get(&target_name).cloned().unwrap_or_else(|| self.active_workspace.clone());
        let focus_changed = self.focused_output_name.as_deref() != Some(target_name.as_str());
        self.focused_output_name = Some(target_name.clone());

        if current_ws == workspace {
            workspace.clone_into(&mut self.active_workspace);
            self.clear_workspace_urgent(workspace);
            if focus_changed {
                self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
            }
            self.focus_top_on_active_workspace();
            self.needs_redraw = true;
            return;
        }

        self.remember_frames();
        if let Some(other_output) = self.output_showing(workspace)
            && other_output.name() != target_name
        {
            // Swap the active monitor's workspace with the other monitor's workspace, keeping focus on target_name.
            let other_name = other_output.name();
            self.output_workspaces.insert(target_name, workspace.to_owned());
            self.output_workspaces.insert(other_name, current_ws);
            workspace.clone_into(&mut self.active_workspace);
            self.clear_workspace_urgent(workspace);
            self.sync_space();
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
            self.focus_top_on_active_workspace();
            self.needs_redraw = true;
            return;
        }

        // Workspace is unshown (new or parked in background): show it on target_name and park current_ws.
        let old_num = current_ws.parse::<i64>().unwrap_or(1);
        let new_num = workspace.parse::<i64>().unwrap_or(1);
        workspace.clone_into(&mut self.active_workspace);
        self.output_workspaces.insert(target_name, workspace.to_owned());
        self.clear_workspace_urgent(workspace);
        self.effects.start_workspace_slide(if new_num >= old_num { 1.0 } else { -1.0 });
        self.sync_space();
        self.resync_active_waydroid_display();
        self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        self.focus_top_on_active_workspace();
        self.needs_redraw = true;
    }

    /// Re-send `xdg_toplevel.configure` to the largest visible tiled `waydroid.*` window on the
    /// active workspace so Waydroid's shared Android `Display 0` always matches the active
    /// workspace's tile dimensions after workspace switches or sibling Android window closes (`H272`).
    fn resync_active_waydroid_display(&self) {
        let ws = &self.active_workspace;
        let largest = self
            .windows
            .iter()
            .filter(|m| m.is_visible() && m.workspace == *ws && m.app_id().starts_with("waydroid."))
            .filter_map(|m| {
                let sz = m.pending_tile_loc.map(|p| p.size).or_else(|| m.tile_rect.map(|r| r.size))?;
                Some((i64::from(sz.w) * i64::from(sz.h), m.window.clone()))
            })
            .max_by_key(|(area, _)| *area)
            .map(|(_, win)| win);
        if let Some(win) = largest
            && let Some(toplevel) = win.toplevel()
        {
            toplevel.send_configure();
        }
    }

    /// Whether `managed` should float as a child/transient/dialog window rather than claim a tiled grid slot.
    ///
    /// Covers explicit protocol parents (`xdg_toplevel::set_parent`, X11 `WM_TRANSIENT_FOR`, X11 dialog/popup
    /// window types), standalone fixed-size or small-bounded dialogs (e.g. tray-spawned quit/confirmation
    /// prompts like Stream Deck's quit dialog with no open main window, `H253`), AND fixed-size secondary
    /// dialogs spawned by an already-mapped parent window of the same process.
    #[must_use]
    pub fn window_is_floating_child(&self, managed: &ManagedWindow) -> bool {
        if managed.user_tiled {
            return false;
        }
        if managed.is_floating_child() || managed.is_small_dialog_bounds() {
            return true;
        }
        managed.is_fixed_size() && self.same_pid_parent_address(managed).is_some()
    }

    /// Find a non-fixed, non-floating tiled window belonging to the same process (PID) on the same
    /// workspace — preferring an earlier window (`other.id < managed.id`) while still matching a main
    /// resizable window opened moments after a fixed-size splash/helper/dialog of the same PID.
    ///
    /// A minimised dialog can belong to a minimised window, so that both come back together.
    #[must_use]
    fn same_pid_parent_address(&self, managed: &ManagedWindow) -> Option<String> {
        let pid = self.client_pid_for(managed)?;
        let matches_parent = |other: &&ManagedWindow| {
            other.address != managed.address
                && (other.is_visible() || (managed.minimised && other.minimised))
                && !other.is_auxiliary_tiny()
                && !other.is_floating_child()
                && !other.is_fixed_size()
                && other.workspace == managed.workspace
                && self.client_pid_for(other) == Some(pid)
        };
        self.windows
            .iter()
            .find(|other| other.id < managed.id && matches_parent(other))
            .or_else(|| self.windows.iter().find(matches_parent))
            .map(|other| other.address.clone())
    }

    /// Address of the managed parent window of `window`, if it is a Wayland `xdg_toplevel` with `set_parent`,
    /// an X11 window with `WM_TRANSIENT_FOR`, or a fixed-size owned dialog of a same-PID parent window.
    #[must_use]
    pub fn parent_address_for_window(&self, window: &Window) -> Option<String> {
        if let Some(parent_surface) = window.toplevel().and_then(smithay::wayland::shell::xdg::ToplevelSurface::parent)
        {
            return self
                .windows
                .iter()
                .find(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == parent_surface.id()))
                .map(|m| m.address.clone());
        }
        if let Some(parent_x11) = window.x11_surface().and_then(X11Surface::is_transient_for) {
            return self
                .windows
                .iter()
                .find(|m| m.window.x11_surface().is_some_and(|x| x.window_id() == parent_x11))
                .map(|m| m.address.clone());
        }
        if let Some(managed) = self.windows.iter().find(|m| m.window == *window)
            && managed.is_fixed_size()
        {
            return self.same_pid_parent_address(managed);
        }
        None
    }

    /// Workspace of the managed parent window of `window`, if any.
    #[must_use]
    pub fn parent_workspace_for_window(&self, window: &Window) -> Option<String> {
        let parent_addr = self.parent_address_for_window(window)?;
        self.windows.iter().find(|m| m.address == parent_addr).map(|m| m.workspace.clone())
    }

    /// Synchronize a child window's workspace to match its parent after `set_parent` / `WM_TRANSIENT_FOR` changes.
    pub fn sync_child_parent_relationship(&mut self, window: &Window) {
        let Some(parent_ws) = self.parent_workspace_for_window(window) else {
            self.relayout_workspace();
            return;
        };
        if let Some(child) = self.windows.iter_mut().find(|m| m.window == *window) {
            child.workspace = parent_ws;
        }
        self.sync_space();
    }

    /// Move a window silently onto `workspace` without switching active focus to that workspace.
    pub fn move_window_to_workspace(&mut self, address: &str, workspace: &str) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        self.remember_frames();
        workspace.clone_into(&mut self.windows[idx].workspace);
        self.windows[idx].minimised = false;
        self.windows[idx].cascade = None;
        let child_addrs: Vec<String> = self
            .windows
            .iter()
            .filter(|m| self.parent_address_for_window(&m.window).as_deref() == Some(address))
            .map(|m| m.address.clone())
            .collect();
        for child_addr in child_addrs {
            if let Some(child) = self.windows.iter_mut().find(|w| w.address == child_addr) {
                workspace.clone_into(&mut child.workspace);
                child.minimised = false;
                child.cascade = None;
            }
        }
        self.sync_space();
        self.focus_top_on_active_workspace();
        self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        self.needs_redraw = true;
        true
    }

    /// The focused monitor's usable area (global logical coordinates) after subtracting its `wlr-layer-shell`
    /// exclusive zones (such as `neodesk-bar` and the Slide-Out App Menu Bar Tray when open): where new windows open.
    #[must_use]
    pub fn usable_work_area(&self) -> Rectangle<i32, Logical> {
        self.workspace_area(&self.active_workspace)
    }

    /// Whether `window` is allowed to render or receive pointer input on `output`.
    ///
    /// A managed window belongs strictly to the single monitor showing its workspace — so an oversized
    /// client that ignores its tiled configure width can NEVER spill across onto an adjacent monitor.
    /// Only a window currently in an interactive `GrabMode::Move` drag is allowed to cross monitors
    /// until dropped.
    #[must_use]
    pub fn window_belongs_to_output(&self, window: &Window, output: &Output) -> bool {
        let Some(managed) = self.windows.iter().find(|m| m.window == *window) else {
            return true;
        };
        if !managed.is_visible() || managed.mapping == SurfaceMappingState::PendingInitialBuffer {
            return false;
        }
        if self.active_grab.as_ref().is_some_and(|g| g.mode == GrabMode::Move && g.address == managed.address) {
            return true;
        }
        self.output_workspaces.get(&output.name()).is_some_and(|shown| *shown == managed.workspace)
    }

    /// The part of the screen that `managed`, now at `win_loc`, may draw on; `None` for a window without a tile.
    #[must_use]
    pub fn tile_on_screen(
        &self,
        managed: &ManagedWindow,
        win_loc: Point<i32, Logical>,
    ) -> Option<Rectangle<i32, Logical>> {
        let tile = managed.tile_rect.filter(|_| !managed.fullscreen)?;
        let dragged =
            self.active_grab.as_ref().is_some_and(|g| g.mode == GrabMode::Move && g.address == managed.address);
        Some(crate::layout::tile_on_screen(tile, win_loc, dragged))
    }

    /// Topmost managed window under global logical point `pos` belonging to the monitor at `pos`,
    /// returning `(window, render_location)` where `render_location = win_loc - window.geometry().loc`
    /// (matching Smithay's `Space::element_under` and DRM/capture surface placement).
    ///
    /// Prevents an oversized window on monitor A from intercepting clicks or focus on monitor B, and
    /// prevents a tiled CSD window's clipped drop-shadow margin from stealing input from adjacent tiles.
    #[must_use]
    pub fn window_under_on_output(&self, pos: Point<f64, Logical>) -> Option<(Window, Point<i32, Logical>)> {
        let output = self.output_at(pos);
        for window in self.space.elements().rev() {
            if let Some(ref out) = output
                && !self.window_belongs_to_output(window, out)
            {
                continue;
            }
            let Some(win_loc) = self.space.element_location(window) else {
                continue;
            };
            let geo = window.geometry();
            let managed_match = self.windows.iter().find(|m| m.window == *window);
            let is_tiled = managed_match.is_some_and(|m| !m.fullscreen && !self.window_is_floating_child(m));
            if is_tiled {
                let hit_rect =
                    managed_match.and_then(|m| m.tile_rect).unwrap_or_else(|| Rectangle::new(win_loc, geo.size));
                if hit_rect.size.w > 0 && hit_rect.size.h > 0 && !hit_rect.to_f64().contains(pos) {
                    continue;
                }
            }
            let render_loc = win_loc - geo.loc;
            if window.surface_under(pos - render_loc.to_f64(), WindowSurfaceType::ALL).is_some() {
                return Some((window.clone(), render_loc));
            }
        }
        None
    }

    /// Tile the windows of every workspace a monitor shows inside that monitor's usable area.
    pub fn relayout_workspace(&mut self) {
        let shown: Vec<(Output, String)> = self
            .outputs
            .iter()
            .filter_map(|o| self.output_workspaces.get(&o.name()).map(|ws| (o.clone(), ws.clone())))
            .collect();
        for (output, workspace) in shown {
            let Some(area) = self.usable_area_of(&output) else {
                continue;
            };
            let output_rect = self.space.output_geometry(&output).unwrap_or(area);
            self.tile_workspace(&workspace, area, output_rect);
        }
        self.sync_output_scales();
        self.sync_idle_inhibitors();
        self.needs_redraw = true;
    }

    /// Clamp `rect` to truly fixed-size client dialog bounds (`min_size == max_size`), letting every
    /// resizable workspace application dynamically adapt to fill 100% of its available tiled cell.
    fn constrained_placement(
        rect: Rectangle<i32, Logical>,
        area: Rectangle<i32, Logical>,
        min_sz: Size<i32, Logical>,
        max_sz: Size<i32, Logical>,
        tiled_state: bool,
    ) -> (Point<i32, Logical>, Size<i32, Logical>, bool) {
        let fixed_dialog = min_sz.w > 0 && min_sz.w == max_sz.w && min_sz.h > 0 && min_sz.h == max_sz.h;
        let mut target_w = if fixed_dialog
            || (max_sz.w > 0 && max_sz.w < rect.size.w && max_sz.w <= 640 && max_sz.h > 0 && max_sz.h <= 640)
        {
            rect.size.w.min(max_sz.w)
        } else {
            rect.size.w
        };
        let mut target_h = if fixed_dialog
            || (max_sz.h > 0 && max_sz.h < rect.size.h && max_sz.w > 0 && max_sz.w <= 640 && max_sz.h <= 640)
        {
            rect.size.h.min(max_sz.h)
        } else {
            rect.size.h
        };
        if min_sz.w > 0 && target_w < min_sz.w {
            target_w = min_sz.w.min(area.size.w.max(1));
        }
        if min_sz.h > 0 && target_h < min_sz.h {
            target_h = min_sz.h.min(area.size.h.max(1));
        }
        let target_size = Size::from((target_w.max(1), target_h.max(1)));
        let constrained = fixed_dialog || target_size.w < rect.size.w || target_size.h < rect.size.h;
        let place_loc = if constrained && tiled_state {
            let cx = rect.loc.x + (rect.size.w - target_size.w) / 2;
            let cy = rect.loc.y + (rect.size.h - target_size.h) / 2;
            let max_x = (area.loc.x + area.size.w - target_size.w).max(area.loc.x);
            let max_y = (area.loc.y + area.size.h - target_size.h).max(area.loc.y);
            Point::from((cx.clamp(area.loc.x, max_x), cy.clamp(area.loc.y, max_y)))
        } else {
            rect.loc
        };
        (place_loc, target_size, constrained)
    }

    /// How many steps beside `center` the dialog `managed` goes, so that it does not cover the title of another one.
    ///
    /// It looks for a place when it opens, and again when it changes its size; after that it stays where it is, also when
    /// the others close. `placed` has the dialogs that already got their place in this layout.
    fn cascade_of(
        &self,
        managed: &ManagedWindow,
        center: Point<i32, Logical>,
        size: Size<i32, Logical>,
        area: Rectangle<i32, Logical>,
        placed: &[(String, Point<i32, Logical>)],
    ) -> i32 {
        if let Some(found) = managed.cascade.filter(|found| found.size == size) {
            return found.steps;
        }
        let taken: Vec<Point<i32, Logical>> = self
            .windows
            .iter()
            .filter(|m| m.address != managed.address && m.workspace == managed.workspace)
            .filter(|m| m.cascade.is_some() || m.floating_pos.is_some() || placed.iter().any(|(a, _)| *a == m.address))
            .filter(|m| !m.fullscreen && !m.is_unmapped() && self.window_is_floating_child(m))
            .filter_map(|m| {
                placed
                    .iter()
                    .find(|(a, _)| *a == m.address)
                    .map(|(_, at)| *at)
                    .or_else(|| self.space.element_location(&m.window))
                    .or_else(|| m.last_frame.map(|frame| frame.loc))
            })
            .collect();
        crate::layout::cascade_steps(center, size, area, &taken)
    }

    /// Tile `workspace`'s non-minimised windows inside `area`; a fullscreen window covers `output_rect`,
    /// while child/transient/dialog windows float centered above their parent without splitting the grid.
    #[allow(clippy::too_many_lines)] // handles fullscreen, floating children, tiled Wayland/X11, and atomic configure->commit sync
    fn tile_workspace(&mut self, workspace: &str, area: Rectangle<i32, Logical>, output_rect: Rectangle<i32, Logical>) {
        // Keep already-mapped neighbors completely undisturbed while a newly opened window is still
        // `PendingInitialBuffer` (`#120`): reconcile the real dwindle tree over `Mapped` windows only,
        // and compute a separate provisional layout solely to send the pending window its initial tile size.
        let tiled: Vec<String> = self
            .windows
            .iter()
            .filter(|m| {
                m.mapping == SurfaceMappingState::Mapped
                    && !m.minimised
                    && !m.fullscreen
                    && !m.is_auxiliary_tiny()
                    && !self.window_is_floating_child(m)
                    && m.workspace == workspace
            })
            .map(|m| m.address.clone())
            .collect();
        let pending_tiled: Vec<String> = self
            .windows
            .iter()
            .filter(|m| {
                m.mapping == SurfaceMappingState::PendingInitialBuffer
                    && !m.minimised
                    && !m.fullscreen
                    && !m.is_auxiliary_tiny()
                    && !self.window_is_floating_child(m)
                    && m.workspace == workspace
            })
            .map(|m| m.address.clone())
            .collect();
        let tree = self.dwindle.entry(workspace.to_owned()).or_default();
        // Prefer the most recently focused window already present in `tree` so the split target when a
        // pending window transitions `PendingInitialBuffer -> Mapped` matches the provisional layout.
        let focused = self
            .windows
            .iter()
            .filter(|m| tiled.contains(&m.address) && tree.as_ref().is_some_and(|n| n.contains(&m.address)))
            .max_by_key(|m| m.focus_rank)
            .or_else(|| self.windows.iter().filter(|m| tiled.contains(&m.address)).max_by_key(|m| m.focus_rank))
            .map(|m| m.address.clone());
        let cells = crate::layout::reconcile(tree, &tiled, focused.as_deref(), area, self.gaps);
        let provisional_cells = if pending_tiled.is_empty() {
            Vec::new()
        } else {
            let mut provisional_tree = tree.clone();
            let mut all_tiled = Vec::with_capacity(tiled.len() + pending_tiled.len());
            all_tiled.extend(tiled.iter().cloned());
            all_tiled.extend(pending_tiled.iter().cloned());
            crate::layout::reconcile(&mut provisional_tree, &all_tiled, focused.as_deref(), area, self.gaps)
        };
        let mut pending_updates: Vec<(String, Option<PendingTileLocation>)> = Vec::new();
        let mut tile_rects: Vec<(String, Option<Rectangle<i32, Logical>>)> = Vec::new();
        let mut floating_children: Vec<(u64, Window)> = Vec::new();
        let mut floating_places: Vec<(String, Point<i32, Logical>)> = Vec::new();
        let mut cascades: Vec<(String, Cascade)> = Vec::new();
        let mut transition_updates: Vec<(String, Option<WindowTransition>)> = Vec::new();
        let mut geometry_events: Vec<(String, String, i32, i32)> = Vec::new();
        let mut waydroid_tiled: Vec<(String, i32, i32, bool)> = Vec::new();
        let now = Instant::now();
        let active_resize_on_ws = self.active_grab.as_ref().is_some_and(|g| match &g.mode {
            GrabMode::SplitResize { workspace: ws, .. } => ws == workspace,
            GrabMode::Resize { .. } => self.windows.iter().any(|w| w.address == g.address && w.workspace == workspace),
            GrabMode::Move => false,
        });
        let animate_windows = self.effects.motion.enabled() && !self.game_mode.enabled && !active_resize_on_ws;
        let grabbed_addr = self.active_grab.as_ref().map(|g| g.address.clone());
        let mut next_gen = self.transition_generation;
        for managed in self.windows.iter().filter(|m| m.is_visible() && m.workspace == workspace) {
            let current_loc = self.space.element_location(&managed.window);
            let current_size = managed.window.geometry().size;
            let same_output = current_loc.is_some_and(|loc| output_rect.contains(loc));
            let prev_visual_f64 = if managed.mapping == SurfaceMappingState::Mapped
                && same_output
                && current_size.w > 0
                && current_size.h > 0
            {
                managed
                    .transition
                    .filter(|tr| tr.is_active(now))
                    .map(|tr| tr.current_rect(now))
                    .or_else(|| managed.tile_rect.map(Rectangle::to_f64))
                    .or_else(|| current_loc.map(|loc| Rectangle::new(loc, current_size).to_f64()))
            } else {
                None
            };
            let maybe_transition = |prev: Option<Rectangle<f64, Logical>>,
                                    target: Rectangle<i32, Logical>,
                                    addr: &str,
                                    gen_counter: &mut u64|
             -> Option<WindowTransition> {
                if !animate_windows || grabbed_addr.as_deref() == Some(addr) {
                    return None;
                }
                let from = prev?;
                let to = target.to_f64();
                // Only animate crisp 1:1 pure translations (e.g. swapping equal-sized tiles). Never stretch,
                // squash, or cross-dissolve mismatched window textures during resizes, sibling splits, or
                // slide-out menubar height changes (`H254`).
                let pure_move = (from.size.w - to.size.w).abs() < 1.0 && (from.size.h - to.size.h).abs() < 1.0;
                let moved = (from.loc.x - to.loc.x).abs() >= 1.0 || (from.loc.y - to.loc.y).abs() >= 1.0;
                if !pure_move || !moved {
                    return None;
                }
                *gen_counter = gen_counter.wrapping_add(1).max(1);
                Some(WindowTransition::start(from, to, *gen_counter, now))
            };
            if !managed.fullscreen && !managed.is_auxiliary_tiny() && self.window_is_floating_child(managed) {
                let anchor = self
                    .parent_address_for_window(&managed.window)
                    .and_then(|parent_addr| {
                        cells.iter().find(|(a, _)| *a == parent_addr).map(|(_, r)| *r).or_else(|| {
                            self.windows.iter().find(|p| p.address == parent_addr).and_then(|p| {
                                let loc = self.space.element_location(&p.window)?;
                                let sz = p.window.geometry().size;
                                (sz.w > 0 && sz.h > 0).then_some(Rectangle::new(loc, sz))
                            })
                        })
                    })
                    .unwrap_or(area);
                // The place the user gave the dialog, or the middle of its parent unless another dialog is there.
                let mut place = |size: Size<i32, Logical>| {
                    let at = if let Some(own) = managed.floating_pos {
                        crate::layout::cascade_place(own, size, area, 0)
                    } else {
                        let center = Point::from((
                            anchor.loc.x + (anchor.size.w - size.w) / 2,
                            anchor.loc.y + (anchor.size.h - size.h) / 2,
                        ));
                        let mut steps = 0;
                        if managed.mapping == SurfaceMappingState::Mapped {
                            steps = self.cascade_of(managed, center, size, area, &floating_places);
                            cascades.push((managed.address.clone(), Cascade { size, steps }));
                        }
                        crate::layout::cascade_place(center, size, area, steps)
                    };
                    floating_places.push((managed.address.clone(), at));
                    at
                };
                if let Some(toplevel) = managed.window.toplevel() {
                    let (min_sz, max_sz) = managed.toplevel_size_bounds();
                    let initial_done = with_states(toplevel.wl_surface(), |states| {
                        states
                            .data_map
                            .get::<XdgToplevelSurfaceData>()
                            .and_then(|d| d.lock().ok())
                            .is_some_and(|d| d.initial_configure_sent)
                    });
                    let geo_sz = managed.window.geometry().size;
                    let nat_w = if let Some(usz) = managed.floating_size {
                        usz.w
                    } else if geo_sz.w > 0 {
                        geo_sz.w
                    } else if min_sz.w > 0 {
                        min_sz.w
                    } else {
                        max_sz.w
                    };
                    let nat_h = if let Some(usz) = managed.floating_size {
                        usz.h
                    } else if geo_sz.h > 0 {
                        geo_sz.h
                    } else if min_sz.h > 0 {
                        min_sz.h
                    } else {
                        max_sz.h
                    };
                    let clamped_w = nat_w.min(area.size.w.max(1));
                    let clamped_h = nat_h.min(area.size.h.max(1));
                    let needs_clamp =
                        (nat_w > area.size.w && area.size.w > 0) || (nat_h > area.size.h && area.size.h > 0);
                    let place_loc = if clamped_w > 0 && clamped_h > 0 {
                        place((clamped_w, clamped_h).into())
                    } else {
                        managed.floating_pos.unwrap_or_else(|| {
                            Point::from((anchor.loc.x + anchor.size.w / 4, anchor.loc.y + anchor.size.h / 4))
                        })
                    };
                    let send_explicit = (needs_clamp || managed.is_fixed_size() || managed.floating_size.is_some())
                        && clamped_w > 0
                        && clamped_h > 0;
                    toplevel.with_pending_state(|state| {
                        state.size = send_explicit.then(|| Size::from((clamped_w.max(1), clamped_h.max(1))));
                        state.bounds = Some(area.size);
                        state.states.unset(xdg_toplevel::State::Maximized);
                        for edge in TILED_STATES {
                            state.states.unset(edge);
                        }
                    });
                    if initial_done {
                        toplevel.send_pending_configure();
                    }
                    self.space.map_element(managed.window.clone(), place_loc, false);
                } else if let Some(x11) = managed.window.x11_surface() {
                    let cur = managed
                        .floating_size
                        .unwrap_or_else(|| crate::xwayland::without_shadow(x11, x11.last_configure()).size);
                    let w = if cur.w > 0 { cur.w.min(area.size.w.max(1)) } else { (area.size.w / 2).max(1) };
                    let h = if cur.h > 0 { cur.h.min(area.size.h.max(1)) } else { (area.size.h / 2).max(1) };
                    let target_rect = Rectangle::new(place((w, h).into()), (w, h).into());
                    self.space.map_element(managed.window.clone(), target_rect.loc, false);
                    let _ = x11.set_maximized(false);
                    crate::xwayland::place(x11, target_rect);
                }
                pending_updates.push((managed.address.clone(), None));
                tile_rects.push((managed.address.clone(), None));
                floating_children.push((managed.focus_rank, managed.window.clone()));
                continue;
            }
            let is_pending_initial = managed.mapping == SurfaceMappingState::PendingInitialBuffer;
            let placed = if managed.fullscreen {
                Some((output_rect, false))
            } else if is_pending_initial {
                provisional_cells.iter().find(|(a, _)| *a == managed.address).map(|(_, rect)| (*rect, true))
            } else {
                cells.iter().find(|(a, _)| *a == managed.address).map(|(_, rect)| (*rect, true))
            };
            let Some((rect, tiled_state)) = placed else {
                if self.space.element_location(&managed.window).is_some() {
                    self.space.relocate_element(&managed.window, area.loc);
                } else {
                    self.space.map_element(managed.window.clone(), area.loc, false);
                }
                pending_updates.push((managed.address.clone(), None));
                tile_rects.push((managed.address.clone(), None));
                if let Some(toplevel) = managed.window.toplevel() {
                    let initial_done = with_states(toplevel.wl_surface(), |states| {
                        states
                            .data_map
                            .get::<XdgToplevelSurfaceData>()
                            .and_then(|d| d.lock().ok())
                            .is_some_and(|d| d.initial_configure_sent)
                    });
                    toplevel.with_pending_state(|state| {
                        state.size = None;
                        state.states.unset(xdg_toplevel::State::Maximized);
                        for edge in TILED_STATES {
                            state.states.unset(edge);
                        }
                    });
                    if initial_done {
                        toplevel.send_pending_configure();
                    }
                }
                continue;
            };
            if let Some(toplevel) = managed.window.toplevel() {
                let (min_sz, max_sz) = managed.toplevel_size_bounds();
                let initial_done = with_states(toplevel.wl_surface(), |states| {
                    states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok())
                        .is_some_and(|d| d.initial_configure_sent)
                });
                let (place_loc, target_size, constrained) =
                    Self::constrained_placement(rect, area, min_sz, max_sz, tiled_state);
                let current_loc = self.space.element_location(&managed.window);
                let current_size = managed.window.geometry().size;
                let prev_configured_size = toplevel.with_committed_state(|state| state.and_then(|state| state.size));
                let same_output = current_loc.is_some_and(|loc| output_rect.contains(loc));
                let client_tracks_configure = prev_configured_size.is_some_and(|sz| sz == current_size)
                    || managed.pending_tile_loc.is_some_and(|p| p.size == target_size);
                let defer_relocate = initial_done
                    && managed.mapping == SurfaceMappingState::Mapped
                    && same_output
                    && client_tracks_configure
                    && current_size.w > 0
                    && current_size.h > 0
                    && current_size != target_size;
                // Tiled windows carry `TILED_*` (never `Maximized`) with the exact tile dimensions so
                // native Wayland and Wine/Win32 apps size strictly inside their tile cell without
                // entering `WS_MAXIMIZE` border-overhang mode or spilling past the screen edges.
                toplevel.with_pending_state(|state| {
                    state.size = Some(target_size);
                    state.bounds = Some(area.size);
                    state.states.unset(xdg_toplevel::State::Maximized);
                    for edge in TILED_STATES {
                        if tiled_state && !constrained {
                            state.states.set(edge);
                        } else {
                            state.states.unset(edge);
                        }
                    }
                });
                let configured_serial = if initial_done { toplevel.send_pending_configure() } else { None };
                let target_rect = Rectangle::new(place_loc, target_size);
                let prev_target_size =
                    managed.pending_tile_loc.map(|p| p.size).or_else(|| managed.tile_rect.map(|r| r.size));
                let app_id = managed.app_id();
                if prev_target_size != Some(target_size) && target_size.w > 0 && target_size.h > 0 {
                    geometry_events.push((managed.address.clone(), app_id.clone(), target_size.w, target_size.h));
                }
                if initial_done && app_id.starts_with("waydroid.") {
                    waydroid_tiled.push((
                        managed.address.clone(),
                        target_size.w,
                        target_size.h,
                        configured_serial.is_some(),
                    ));
                }
                let transition = maybe_transition(prev_visual_f64, target_rect, &managed.address, &mut next_gen);
                let clear_stale_transition = managed.transition.is_some()
                    && prev_visual_f64.is_some_and(|from| {
                        (from.size.w - f64::from(target_rect.size.w)).abs() >= 1.0
                            || (from.size.h - f64::from(target_rect.size.h)).abs() >= 1.0
                    });
                if transition.is_some() || clear_stale_transition {
                    transition_updates.push((managed.address.clone(), transition));
                }
                let effective_pending = if defer_relocate {
                    if let Some(serial) = configured_serial {
                        // Preserve the earliest `queued_at` across consecutive configures (e.g. live seam drags)
                        // so a client lagging one frame never starves tile relocation (`M6`).
                        let queued_at = managed.pending_tile_loc.map_or_else(Instant::now, |p| p.queued_at);
                        Some(PendingTileLocation {
                            serial,
                            location: place_loc,
                            size: target_size,
                            tile_rect: Some(target_rect),
                            queued_at,
                        })
                    } else {
                        // A follow-up relayout (e.g. slide-out tray unmapping right after releasing
                        // exclusive_zone) asks for the exact same target_size so `send_pending_configure`
                        // returns `None`: keep holding the in-flight `PendingTileLocation` until the
                        // client commits the resized buffer instead of teleporting the old buffer early (`H254`).
                        managed.pending_tile_loc.filter(|p| p.size == target_size).map(|existing| PendingTileLocation {
                            serial: existing.serial,
                            location: place_loc,
                            size: target_size,
                            tile_rect: Some(target_rect),
                            queued_at: existing.queued_at,
                        })
                    }
                } else {
                    None
                };
                if let Some(pending) = effective_pending {
                    // Hold the window at its existing origin and keep its prior clip rect until the client
                    // commits the matching resized buffer so exclusive-zone changes (slide-out menu) AND
                    // size-only sibling splits never clip prematurely or warp pixels (`H190`, `H254`).
                    pending_updates.push((managed.address.clone(), Some(pending)));
                } else {
                    if self.space.element_location(&managed.window).is_some() {
                        self.space.relocate_element(&managed.window, place_loc);
                    } else {
                        self.space.map_element(managed.window.clone(), place_loc, false);
                    }
                    pending_updates.push((managed.address.clone(), None));
                    // Do not draw a focus border or tile clip for a window that has not committed its
                    // first buffer yet (`#120`).
                    tile_rects.push((managed.address.clone(), (!is_pending_initial).then_some(target_rect)));
                }
            } else if let Some(x11) = managed.window.x11_surface() {
                let target_rect = x11
                    .size_hints()
                    .and_then(|hints| match (hints.min_size, hints.max_size) {
                        (Some((min_w, min_h)), Some((max_w, max_h)))
                            if min_w == max_w && min_h == max_h && min_w > 0 && min_h > 0 =>
                        {
                            let bounds = Rectangle::from_size((min_w, min_h).into());
                            let size = crate::xwayland::without_shadow(x11, bounds).size;
                            let (loc, sz, _) = Self::constrained_placement(rect, area, size, size, tiled_state);
                            Some(Rectangle::new(loc, sz))
                        }
                        _ => None,
                    })
                    .unwrap_or(rect);
                let transition = maybe_transition(prev_visual_f64, target_rect, &managed.address, &mut next_gen);
                let clear_stale_transition = managed.transition.is_some()
                    && prev_visual_f64.is_some_and(|from| {
                        (from.size.w - f64::from(target_rect.size.w)).abs() >= 1.0
                            || (from.size.h - f64::from(target_rect.size.h)).abs() >= 1.0
                    });
                if transition.is_some() || clear_stale_transition {
                    transition_updates.push((managed.address.clone(), transition));
                }
                if self.space.element_location(&managed.window).is_some() {
                    self.space.relocate_element(&managed.window, target_rect.loc);
                } else {
                    self.space.map_element(managed.window.clone(), target_rect.loc, false);
                }
                pending_updates.push((managed.address.clone(), None));
                tile_rects.push((managed.address.clone(), Some(target_rect)));
                if managed.tile_rect.map(|r| r.size) != Some(target_rect.size)
                    && target_rect.size.w > 0
                    && target_rect.size.h > 0
                {
                    geometry_events.push((
                        managed.address.clone(),
                        managed.app_id(),
                        target_rect.size.w,
                        target_rect.size.h,
                    ));
                }
                let _ = x11.set_maximized(false);
                crate::xwayland::place(x11, target_rect);
            }
        }
        // Waydroid shares one Android Display 0 across multi-window toplevels and hotplugs it to
        // the LAST `xdg_toplevel.configure` received. Only when a smaller `waydroid.*` window was
        // actually configured after a larger one during THIS relayout, send a final configure to
        // the largest one last so Display 0 stays big enough for every tile without redundant
        // hotplugs on unrelated relayouts (`H272`).
        if waydroid_tiled.len() >= 2
            && let Some((largest_idx, (largest_addr, lw, lh, _))) =
                waydroid_tiled.iter().enumerate().max_by_key(|(_, (_, w, h, _))| i64::from(*w) * i64::from(*h))
            && waydroid_tiled[largest_idx + 1..]
                .iter()
                .any(|(_, w, h, configured)| *configured && (*w != *lw || *h != *lh))
            && let Some(m) = self.windows.iter().find(|w| w.address == *largest_addr)
            && let Some(toplevel) = m.window.toplevel()
        {
            toplevel.send_configure();
        }
        self.transition_generation = next_gen;
        floating_children.sort_by_key(|(rank, _)| *rank);
        for (_, child_win) in floating_children {
            self.space.raise_element(&child_win, false);
            if let Some(x11) = child_win.x11_surface()
                && let Some(xwm) = &mut self.xwm
            {
                let _ = xwm.raise_window(x11);
            }
        }
        for (addr, pending) in pending_updates {
            if let Some(m) = self.windows.iter_mut().find(|w| w.address == addr) {
                m.pending_tile_loc = pending;
            }
        }
        for (addr, tile_rect) in tile_rects {
            if let Some(m) = self.windows.iter_mut().find(|w| w.address == addr) {
                m.tile_rect = tile_rect;
            }
        }
        for (addr, cascade) in cascades {
            if let Some(m) = self.windows.iter_mut().find(|w| w.address == addr) {
                m.cascade = Some(cascade);
            }
        }
        for (addr, transition) in transition_updates {
            if let Some(m) = self.windows.iter_mut().find(|w| w.address == addr) {
                m.transition = transition;
            }
        }
        for (address, wm_class, width, height) in geometry_events {
            self.emit_event(&Event::WindowGeometryChanged { address, wm_class, width, height });
        }
        self.needs_redraw = true;
    }

    /// After sending the initial configure for a newly committed `waydroid.*` window, ensure any
    /// larger sibling `waydroid.*` window on the same workspace is configured last so Android's
    /// shared Display 0 is never shrunk below the largest visible tile (`H272`).
    pub fn ensure_largest_waydroid_configured_last(&mut self, newly_configured_surface: &WlSurface) {
        let Some(new_m) = self
            .windows
            .iter()
            .find(|m| m.window.toplevel().is_some_and(|t| t.wl_surface().id() == newly_configured_surface.id()))
        else {
            return;
        };
        if !new_m.app_id().starts_with("waydroid.") {
            return;
        }
        let ws = new_m.workspace.clone();
        let new_addr = new_m.address.clone();
        let new_area = new_m
            .pending_tile_loc
            .map(|p| p.size)
            .or_else(|| new_m.tile_rect.map(|r| r.size))
            .map_or(0_i64, |s| i64::from(s.w) * i64::from(s.h));
        let largest_sibling = self
            .windows
            .iter()
            .filter(|m| {
                m.is_visible() && m.workspace == ws && m.address != new_addr && m.app_id().starts_with("waydroid.")
            })
            .filter_map(|m| {
                let sz = m.pending_tile_loc.map(|p| p.size).or_else(|| m.tile_rect.map(|r| r.size))?;
                let area = i64::from(sz.w) * i64::from(sz.h);
                (area > new_area).then_some((area, m.window.clone()))
            })
            .max_by_key(|(area, _)| *area)
            .map(|(_, win)| win);
        if let Some(win) = largest_sibling
            && let Some(toplevel) = win.toplevel()
        {
            toplevel.send_configure();
        }
    }

    /// Apply a deferred synchronized tile relocation on the exact commit where the client attaches its resized buffer.
    pub fn apply_pending_tile_location(&mut self, root: &WlSurface) {
        let Some(idx) = self.windows.iter().position(|m| {
            m.pending_tile_loc.is_some() && m.window.toplevel().is_some_and(|t| t.wl_surface().id() == root.id())
        }) else {
            return;
        };
        let Some(pending) = self.windows[idx].pending_tile_loc else {
            return;
        };
        let size_matches = self.windows[idx].window.geometry().size == pending.size;
        if size_matches || pending.queued_at.elapsed() >= PENDING_TILE_SYNC_TIMEOUT {
            let window = self.windows[idx].window.clone();
            self.windows[idx].pending_tile_loc = None;
            if pending.tile_rect.is_some() {
                self.windows[idx].tile_rect = pending.tile_rect;
            }
            if size_matches && let Some(tr) = self.windows[idx].transition.as_mut() {
                tr.mark_new_buffer(Instant::now());
            }
            let workspace = self.windows[idx].workspace.clone();
            if self.windows[idx].is_visible() && self.output_workspaces.values().any(|w| w == &workspace) {
                self.space.relocate_element(&window, pending.location);
                self.needs_redraw = true;
            }
        }
    }

    /// Notify any active [`WindowTransition`] when a Wayland or `XWayland` window commits a buffer
    /// matching its destination size so the GPU snapshot cross-dissolve begins on that exact frame (`H190`).
    pub fn note_window_buffer_commit(&mut self, root: &WlSurface) {
        let now = Instant::now();
        for m in &mut self.windows {
            let matches_surface = m.window.wl_surface().is_some_and(|s| s.id() == root.id());
            if !matches_surface {
                continue;
            }
            if let Some(tr) = m.transition.as_mut()
                && tr.new_buffer_at.is_none()
            {
                let cur = m.window.geometry().size;
                let dst = tr.to_size_i32();
                if (cur.w - dst.w).abs() <= 2 && (cur.h - dst.h).abs() <= 2 {
                    tr.mark_new_buffer(now);
                    self.needs_redraw = true;
                }
            }
            break;
        }
    }

    /// Prune any completed window geometry transitions and return whether at least one is still animating (`H190`).
    pub fn has_active_window_transitions(&mut self) -> bool {
        let now = Instant::now();
        let mut any_active = false;
        let mut any_finished = false;
        for m in &mut self.windows {
            if let Some(tr) = m.transition {
                if tr.is_active(now) {
                    any_active = true;
                } else {
                    m.transition = None;
                    any_finished = true;
                }
            }
        }
        if any_finished {
            self.needs_redraw = true;
        }
        any_active
    }

    /// Whether any window is currently awaiting a synchronized resized buffer commit.
    #[must_use]
    pub fn has_pending_tile_locations(&self) -> bool {
        self.windows.iter().any(|m| m.pending_tile_loc.is_some())
    }

    /// Settle any synchronized tile relocation whose client did not acknowledge within [`PENDING_TILE_SYNC_TIMEOUT`].
    pub fn flush_expired_pending_tile_locations(&mut self) {
        let now = Instant::now();
        let mut expired: Vec<(usize, PendingTileLocation)> = Vec::new();
        for (idx, m) in self.windows.iter().enumerate() {
            if let Some(pending) = m.pending_tile_loc
                && now.saturating_duration_since(pending.queued_at) >= PENDING_TILE_SYNC_TIMEOUT
            {
                expired.push((idx, pending));
            }
        }
        for (idx, pending) in expired {
            let window = self.windows[idx].window.clone();
            self.windows[idx].pending_tile_loc = None;
            if pending.tile_rect.is_some() {
                self.windows[idx].tile_rect = pending.tile_rect;
            }
            if let Some(tr) = self.windows[idx].transition.as_mut() {
                tr.mark_new_buffer(now);
            }
            let workspace = self.windows[idx].workspace.clone();
            if self.windows[idx].is_visible() && self.output_workspaces.values().any(|w| w == &workspace) {
                self.space.relocate_element(&window, pending.location);
                self.needs_redraw = true;
            }
        }
    }

    /// Begin an interactive move or resize grab on the window identified by `address`.
    pub fn begin_window_grab(&mut self, address: &str, mode: GrabMode, button: Option<u32>) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.address == address) else {
            return false;
        };
        if self.windows[idx].fullscreen {
            return false;
        }
        let window = self.windows[idx].window.clone();
        let initial_loc = self.space.element_location(&window).unwrap_or_else(|| Point::from((0, 0)));
        let geom_sz = window.geometry().size;
        let initial_size = if geom_sz.w > 0 && geom_sz.h > 0 {
            geom_sz
        } else {
            self.space.element_bbox(&window).map_or_else(|| Size::from((640, 480)), |b| b.size)
        };
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
        }
        self.active_grab = Some(WindowGrab {
            address: address.to_owned(),
            mode,
            start_pointer: self.pointer_location,
            initial_loc,
            initial_size,
            applied_delta: (0, 0),
            border_sibling: None,
            button,
        });
        // The window goes over its neighbors, and its dialogs stay on top of it.
        let mut family = self.with_dialogs(idx);
        family.sort_by_key(|member| (*member != idx, self.windows[*member].focus_rank));
        for member in family {
            self.space.raise_element(&self.windows[member].window, false);
        }
        self.update_border_hover_cursor();
        true
    }

    /// Apply the current pointer position to any active interactive window move/resize grab.
    #[allow(clippy::too_many_lines)] // handles Move, edge Resize, and shared-border SplitResize together
    pub fn update_window_grab(&mut self) {
        let Some(grab) = self.active_grab.clone() else {
            return;
        };
        #[allow(clippy::cast_possible_truncation)] // logical pointer delta fits in i32
        let dx = (self.pointer_location.x - grab.start_pointer.x).round() as i32;
        #[allow(clippy::cast_possible_truncation)] // logical pointer delta fits in i32
        let dy = (self.pointer_location.y - grab.start_pointer.y).round() as i32;
        let Some(managed) = self.windows.iter().find(|w| w.address == grab.address) else {
            self.active_grab = None;
            self.update_border_hover_cursor();
            return;
        };
        let is_floating = self.window_is_floating_child(managed);
        let workspace = managed.workspace.clone();
        let window = managed.window.clone();
        match grab.mode {
            GrabMode::Move => {
                let mut next_loc = Point::from((grab.initial_loc.x + dx, grab.initial_loc.y + dy));
                if is_floating {
                    let area = self.workspace_area(&workspace);
                    let sz = window.geometry().size;
                    let w = sz.w.max(1);
                    let h = sz.h.max(1);
                    let max_x = (area.loc.x + area.size.w - w).max(area.loc.x);
                    let max_y = (area.loc.y + area.size.h - h).max(area.loc.y);
                    next_loc = Point::from((next_loc.x.clamp(area.loc.x, max_x), next_loc.y.clamp(area.loc.y, max_y)));
                    if let Some(m) = self.windows.iter_mut().find(|w| w.address == grab.address) {
                        m.floating_pos = Some(next_loc);
                    }
                }
                self.space.relocate_element(&window, next_loc);
            }
            GrabMode::Resize { top, bottom, left, right } => {
                let area = self.workspace_area(&workspace);
                if is_floating {
                    let mut new_w = grab.initial_size.w;
                    let mut new_h = grab.initial_size.h;
                    let mut new_x = grab.initial_loc.x;
                    let mut new_y = grab.initial_loc.y;
                    if right {
                        new_w = (grab.initial_size.w + dx).clamp(240, area.size.w.max(240));
                    }
                    if left {
                        let clamped = (grab.initial_size.w - dx).clamp(240, area.size.w.max(240));
                        new_x = grab.initial_loc.x + (grab.initial_size.w - clamped);
                        new_w = clamped;
                    }
                    if bottom {
                        new_h = (grab.initial_size.h + dy).clamp(160, area.size.h.max(160));
                    }
                    if top {
                        let clamped = (grab.initial_size.h - dy).clamp(160, area.size.h.max(160));
                        new_y = grab.initial_loc.y + (grab.initial_size.h - clamped);
                        new_h = clamped;
                    }
                    if let Some(m) = self.windows.iter_mut().find(|w| w.address == grab.address) {
                        m.floating_pos = Some(Point::from((new_x, new_y)));
                        m.floating_size = Some(Size::from((new_w, new_h)));
                    }
                    self.relayout_workspace();
                } else {
                    let inc_x = dx - grab.applied_delta.0;
                    let inc_y = dy - grab.applied_delta.1;
                    if let Some(tree) = self.dwindle.get_mut(&workspace).and_then(Option::as_mut) {
                        if right {
                            crate::layout::resize_edge(tree, area, self.gaps, &grab.address, true, false, inc_x);
                        }
                        if left {
                            crate::layout::resize_edge(tree, area, self.gaps, &grab.address, true, true, inc_x);
                        }
                        if bottom {
                            crate::layout::resize_edge(tree, area, self.gaps, &grab.address, false, false, inc_y);
                        }
                        if top {
                            crate::layout::resize_edge(tree, area, self.gaps, &grab.address, false, true, inc_y);
                        }
                    }
                    if let Some(active) = self.active_grab.as_mut() {
                        active.applied_delta = (dx, dy);
                    }
                    self.relayout_workspace();
                }
            }
            GrabMode::SplitResize { workspace: split_ws, h_leaf, v_leaf } => {
                let area = self.workspace_area(&split_ws);
                let inc_x = dx - grab.applied_delta.0;
                let inc_y = dy - grab.applied_delta.1;
                let mut moved = false;
                if let Some(tree) = self.dwindle.get_mut(&split_ws).and_then(Option::as_mut) {
                    if let Some(ref leaf) = h_leaf
                        && inc_x != 0
                    {
                        moved |= crate::layout::resize_edge(tree, area, self.gaps, leaf, true, false, inc_x);
                    }
                    if let Some(ref leaf) = v_leaf
                        && inc_y != 0
                    {
                        moved |= crate::layout::resize_edge(tree, area, self.gaps, leaf, false, false, inc_y);
                    }
                }
                if let Some(active) = self.active_grab.as_mut() {
                    active.applied_delta = (dx, dy);
                }
                if moved {
                    self.relayout_workspace();
                }
            }
        }
        self.needs_redraw = true;
    }

    /// Finish any active interactive window grab. Floating dialogs preserve their dropped position (and move
    /// cleanly across monitors); tiled windows dropped on another monitor join that monitor's workspace, or
    /// swap/split cells on their own monitor.
    #[allow(clippy::too_many_lines)] // handles floating, cross-monitor, and tiled drop/swap completion
    pub fn end_window_grab(&mut self) {
        let Some(grab) = self.active_grab.take() else {
            return;
        };
        let is_floating =
            self.windows.iter().find(|w| w.address == grab.address).is_some_and(|m| self.window_is_floating_child(m));
        if grab.mode == GrabMode::Move {
            let drag_dist = (self.pointer_location.x - grab.start_pointer.x).abs()
                + (self.pointer_location.y - grab.start_pointer.y).abs();
            if grab.border_sibling.is_some() && drag_dist < 8.0 {
                self.relayout_workspace();
                self.update_border_hover_cursor();
                return;
            }
            let source = self.windows.iter().find(|w| w.address == grab.address).map(|w| w.workspace.clone());
            let dropped_on =
                self.output_at(self.pointer_location).and_then(|o| self.output_workspaces.get(&o.name()).cloned());
            if is_floating {
                if let (Some(source), Some(target_ws)) = (&source, &dropped_on)
                    && source != target_ws
                {
                    if let Some(m) = self.windows.iter_mut().find(|w| w.address == grab.address) {
                        m.floating_pos = None;
                    }
                    self.move_window_to_workspace(&grab.address, target_ws);
                    self.focus_window_by_address(&grab.address);
                    self.update_border_hover_cursor();
                    return;
                }
                self.relayout_workspace();
                self.update_border_hover_cursor();
                return;
            }
            if let (Some(source), Some(target_ws)) = (&source, &dropped_on)
                && source != target_ws
            {
                self.move_window_to_workspace(&grab.address, target_ws);
                #[allow(clippy::cast_possible_truncation)]
                let point =
                    Point::from((self.pointer_location.x.round() as i32, self.pointer_location.y.round() as i32));
                let area = self.workspace_area(target_ws);
                let drop = self
                    .dwindle
                    .get(target_ws)
                    .and_then(Option::as_ref)
                    .and_then(|tree| crate::layout::classify_drop(tree, area, self.gaps, &grab.address, point));
                if let Some(action) = drop {
                    let tree = self.dwindle.entry(target_ws.clone()).or_default();
                    match action {
                        crate::layout::DropTarget::Swap(t) => {
                            if let Some(node) = tree.as_mut() {
                                crate::layout::swap_leaves(node, &grab.address, &t);
                            }
                        }
                        crate::layout::DropTarget::Split { target, side_by_side, first } => {
                            crate::layout::split_beside(tree, &target, &grab.address, side_by_side, first);
                        }
                        crate::layout::DropTarget::Edge { side_by_side, first } => {
                            crate::layout::place_at_edge(tree, &grab.address, side_by_side, first);
                        }
                    }
                }
                self.focus_window_by_address(&grab.address);
                self.update_border_hover_cursor();
                return;
            }
            let workspace = source.unwrap_or_else(|| self.active_workspace.clone());
            #[allow(clippy::cast_possible_truncation)] // logical pointer position fits in i32
            let point = Point::from((self.pointer_location.x.round() as i32, self.pointer_location.y.round() as i32));
            let area = self.workspace_area(&workspace);
            let mut moving_addr = grab.address.clone();
            let mut drop = self
                .dwindle
                .get(&workspace)
                .and_then(Option::as_ref)
                .and_then(|tree| crate::layout::classify_drop(tree, area, self.gaps, &moving_addr, point));
            // When Shift+dragging directly off a shared border, if the drop lands inside the initial
            // hover side's own cell (e.g. cursor started 1 px on B's side of A|B and dragged right into B),
            // treat the drag as carrying the opposite sibling (`A`) across the seam into `B`.
            if drop.is_none()
                && let Some(ref sibling) = grab.border_sibling
            {
                moving_addr.clone_from(sibling);
                drop = self
                    .dwindle
                    .get(&workspace)
                    .and_then(Option::as_ref)
                    .and_then(|tree| crate::layout::classify_drop(tree, area, self.gaps, &moving_addr, point));
            }
            if let Some(action) = drop {
                let before = self.dwindle.get(&workspace).cloned().flatten();
                let tree = self.dwindle.entry(workspace.clone()).or_default();
                match action {
                    crate::layout::DropTarget::Swap(target) => {
                        if let Some(node) = tree.as_mut() {
                            crate::layout::swap_leaves(node, &moving_addr, &target);
                        }
                    }
                    crate::layout::DropTarget::Split { target, side_by_side, first } => {
                        crate::layout::split_beside(tree, &target, &moving_addr, side_by_side, first);
                    }
                    crate::layout::DropTarget::Edge { side_by_side, first } => {
                        crate::layout::place_at_edge(tree, &moving_addr, side_by_side, first);
                    }
                }
                // If a Shift+border drag crossed into the adjacent sibling's near margin and produced
                // an identical tree (no-op split back onto the same side), swap with that sibling cleanly.
                if let Some(ref sibling) = grab.border_sibling
                    && *tree == before
                    && let Some(node) = tree.as_mut()
                {
                    let other = if moving_addr == grab.address { sibling } else { &grab.address };
                    crate::layout::swap_leaves(node, &moving_addr, other);
                }
            }
        }
        self.relayout_workspace();
        self.update_border_hover_cursor();
    }

    /// Focus the most recently focused visible window on the active workspace, or the modal dialog that blocks it (or
    /// clear focus if there is none).
    pub fn focus_top_on_active_workspace(&mut self) {
        let shown = |m: &ManagedWindow| m.is_visible() && m.workspace == self.active_workspace;
        let last_used = |tiny: bool| {
            let windows = self.windows.iter().enumerate();
            let windows = windows.filter(|(_, m)| shown(m) && (tiny || !m.is_auxiliary_tiny()));
            windows.max_by_key(|(_, m)| m.focus_rank).map(|(idx, _)| idx)
        };
        let next = last_used(false).or_else(|| last_used(true)).map(|top| {
            let front = self.with_modal_dialogs(top);
            (top, front.into_iter().rfind(|idx| shown(&self.windows[*idx])).unwrap_or(top))
        });
        if let Some((top, dialog)) = next
            && top != dialog
        {
            let rank = self.bump_focus_rank();
            self.windows[dialog].focus_rank = rank;
        }
        let next = next.map(|(_, idx)| (self.windows[idx].window.clone(), self.wire_window_for(&self.windows[idx])));
        let give_keyboard = !self.layer_keeps_keyboard();
        if let Some((window, wire)) = next {
            self.apply_window_keyboard_focus(&window, give_keyboard);
            self.emit_event(&Event::ActiveWindowChanged {
                address: Some(wire.address),
                wm_class: Some(wire.wm_class),
                title: Some(wire.title),
                pid: wire.pid,
            });
        } else {
            if give_keyboard && !self.is_locked() {
                self.clear_keyboard_focus();
            }
            self.emit_event(&Event::ActiveWindowChanged { address: None, wm_class: None, title: None, pid: None });
            self.tell_active_window(None);
        }
    }

    /// Address of the currently highest-ranked visible window on the active workspace.
    #[must_use]
    pub fn focused_window_address(&self) -> Option<String> {
        self.windows
            .iter()
            .filter(|m| m.is_visible() && m.workspace == self.active_workspace)
            .max_by_key(|m| m.focus_rank)
            .map(|m| m.address.clone())
    }

    /// Match a live keyboard event against [`Self::shortcuts`] and run its [`Action`] if matched.
    pub fn try_shortcut(&mut self, modifiers: Modifiers, keysym_name: &str, is_release: bool) -> bool {
        if self.is_locked() {
            return false; // never execute desktop shortcuts while locked
        }
        let Some((id, action)) =
            self.shortcuts.match_input(modifiers, keysym_name, is_release).map(|s| (s.id.clone(), s.action.clone()))
        else {
            return false;
        };
        if matches!(action, Action::SwitchWindows { .. }) && self.switcher_goes_on()
            || action == Action::CloseWindow && self.windows_app_gets_close_key()
        {
            return false;
        }
        crate::log_line(&format!("shortcut {id}: {}", action.to_spec()));
        self.asked_at = Some(Instant::now());
        self.execute_action(&action, modifiers);
        true
    }

    /// Execute a built-in compositor [`Action`] or spawn an external program with compositor env vars.
    pub fn execute_action(&mut self, action: &Action, modifiers: Modifiers) {
        match action {
            Action::MinimiseFocused => {
                if let Some(addr) = self.focused_window_address() {
                    self.minimise_window_by_address(&addr);
                }
            }
            Action::CloseFocused => {
                self.close_what_has_the_keyboard();
            }
            Action::CloseWindow => {
                if !self.close_what_has_the_keyboard() {
                    self.spawn_client(&["neodesk".to_owned(), "power-menu".to_owned()]);
                }
            }
            Action::ToggleFullscreen => {
                if let Some(addr) = self.focused_window_address()
                    && let Some(idx) = self.windows.iter().position(|w| w.address == addr)
                {
                    self.set_fullscreen(idx, !self.windows[idx].fullscreen);
                    self.relayout_workspace();
                    self.sync_idle_inhibitors();
                }
            }
            Action::SwitchWorkspace(ws) => self.switch_workspace(ws),
            Action::MoveToWorkspace(ws) => {
                if let Some(addr) = self.focused_window_address() {
                    self.move_window_to_workspace(&addr, ws);
                }
            }
            Action::FocusDirection(dir) => self.focus_direction(*dir),
            Action::SwitchWindows { back } => self.switch_windows(*back, modifiers.difference(Modifiers::SHIFT)),
            Action::SwapDirection(dir) => self.swap_direction(*dir),
            Action::ResizeDirection(dir) => self.resize_direction(*dir),
            Action::LockSession => {
                self.lock_status = SessionLockState::Locked;
                self.cancel_window_switching();
                self.a11y_keys.reset();
                self.clear_client_focus();
                self.emit_event(&Event::LockChanged { locked: true });
                self.spawn_client(&["neodesk-lock".to_owned()]);
            }
            Action::ExitSession => {
                // The desktop process has every app close first. `neodesk` ends the session if that hangs.
                let ending = Ending::LogOut.name();
                self.spawn_client(&["neodesk".to_owned(), "session".to_owned(), ending.to_owned()]);
            }
            Action::Scratchpad { app_id, command } => self.toggle_scratchpad(app_id, command),
            Action::Command(argv) => self.spawn_client(argv),
        }
    }

    /// Show or hide the drop-down overlay window whose `app_id` is `app_id`, starting `command` if none exists.
    pub fn toggle_scratchpad(&mut self, app_id: &str, command: &[String]) {
        self.scratchpad_apps.insert(app_id.to_owned());
        let Some(idx) = self.windows.iter().position(|w| w.app_id() == app_id) else {
            self.spawn_client(command);
            return;
        };
        let address = self.windows[idx].address.clone();
        let showing = self.windows[idx].is_visible() && self.windows[idx].workspace == self.active_workspace;
        if showing {
            self.remember_frames();
            self.windows[idx].workspace = format!("{SCRATCHPAD_PREFIX}{app_id}");
            self.space.unmap_elem(&self.windows[idx].window);
            self.focus_top_on_active_workspace();
        } else {
            self.windows[idx].minimised = false;
            self.windows[idx].workspace.clone_from(&self.active_workspace);
            self.relayout_workspace();
            self.focus_window_by_address(&address);
        }
        self.needs_redraw = true;
    }

    /// Find an adjacent physical monitor in `dir` relative to the currently focused monitor.
    fn adjacent_output_in_direction(&self, dir: Direction) -> Option<Output> {
        let current = self.focused_output()?;
        let cur_geo = self.space.output_geometry(&current)?;
        let center_x = cur_geo.loc.x + cur_geo.size.w / 2;
        let center_y = cur_geo.loc.y + cur_geo.size.h / 2;
        let mut best: Option<(i32, i32, Output)> = None;
        for out in &self.outputs {
            if out == &current {
                continue;
            }
            let Some(geo) = self.space.output_geometry(out) else { continue };
            let other_x = geo.loc.x + geo.size.w / 2;
            let other_y = geo.loc.y + geo.size.h / 2;
            let (dist, perp) = match dir {
                Direction::Right if other_x > center_x => (other_x - center_x, (other_y - center_y).abs()),
                Direction::Left if other_x < center_x => (center_x - other_x, (other_y - center_y).abs()),
                Direction::Down if other_y > center_y => (other_y - center_y, (other_x - center_x).abs()),
                Direction::Up if other_y < center_y => (center_y - other_y, (other_x - center_x).abs()),
                _ => continue,
            };
            if best.as_ref().is_none_or(|b| (dist, perp) < (b.0, b.1)) {
                best = Some((dist, perp, out.clone()));
            }
        }
        best.map(|(_, _, out)| out)
    }

    /// Move focus geometrically in `dir` across tiled windows on the active workspace, crossing seamlessly
    /// onto an adjacent monitor when at the screen edge.
    fn focus_direction(&mut self, dir: Direction) {
        let workspace = self.active_workspace.clone();
        let area = self.workspace_area(&workspace);
        if let Some(current) = self.focused_window_address()
            && let Some(tree) = self.dwindle.get(&workspace).and_then(Option::as_ref)
            && let Some(neighbor) = crate::layout::neighbor_in_direction(tree, area, self.gaps, &current, dir)
        {
            self.focus_window_by_address(&neighbor);
            return;
        }
        if let Some(other_out) = self.adjacent_output_in_direction(dir) {
            self.focus_output(&other_out.name());
            return;
        }
        let visible: Vec<String> = self
            .windows
            .iter()
            .filter(|m| m.is_visible() && m.workspace == workspace)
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

    /// Swap the currently active window with its geometric neighbour in `dir` (or swap with the active
    /// window on an adjacent monitor — or move onto it if empty).
    pub fn swap_direction(&mut self, dir: Direction) {
        let Some(current) = self.focused_window_address() else {
            return;
        };
        let workspace = self.active_workspace.clone();
        let area = self.workspace_area(&workspace);
        if let Some(neighbor) = self
            .dwindle
            .get(&workspace)
            .and_then(Option::as_ref)
            .and_then(|tree| crate::layout::neighbor_in_direction(tree, area, self.gaps, &current, dir))
        {
            if let Some(tree) = self.dwindle.get_mut(&workspace).and_then(Option::as_mut) {
                crate::layout::swap_leaves(tree, &current, &neighbor);
            }
            self.relayout_workspace();
            self.focus_window_by_address(&current);
            return;
        }
        if let Some(other_out) = self.adjacent_output_in_direction(dir)
            && let Some(other_ws) = self.output_workspaces.get(&other_out.name()).cloned()
            && other_ws != workspace
        {
            let other_active = self
                .windows
                .iter()
                .filter(|m| m.is_visible() && !m.is_auxiliary_tiny() && m.workspace == other_ws)
                .max_by_key(|m| m.focus_rank)
                .map(|m| m.address.clone());
            if let Some(other_addr) = other_active {
                self.swap_window_with_active(&other_addr);
                self.focus_window_by_address(&current);
            } else {
                self.move_window_to_workspace(&current, &other_ws);
                self.focus_window_by_address(&current);
            }
        }
    }

    /// Adjust the currently active window's tiled split boundary smoothly in `dir` (`64` logical px step).
    pub fn resize_direction(&mut self, dir: Direction) {
        const STEP_PX: i32 = 64;
        let Some(current) = self.focused_window_address() else {
            return;
        };
        let workspace = self.active_workspace.clone();
        let area = self.workspace_area(&workspace);
        let Some(tree) = self.dwindle.get_mut(&workspace).and_then(Option::as_mut) else {
            return;
        };
        let moved = match dir {
            Direction::Right => {
                crate::layout::resize_edge(tree, area, self.gaps, &current, true, false, STEP_PX)
                    || crate::layout::resize_edge(tree, area, self.gaps, &current, true, true, STEP_PX)
            }
            Direction::Left => {
                crate::layout::resize_edge(tree, area, self.gaps, &current, true, false, -STEP_PX)
                    || crate::layout::resize_edge(tree, area, self.gaps, &current, true, true, -STEP_PX)
            }
            Direction::Down => {
                crate::layout::resize_edge(tree, area, self.gaps, &current, false, false, STEP_PX)
                    || crate::layout::resize_edge(tree, area, self.gaps, &current, false, true, STEP_PX)
            }
            Direction::Up => {
                crate::layout::resize_edge(tree, area, self.gaps, &current, false, false, -STEP_PX)
                    || crate::layout::resize_edge(tree, area, self.gaps, &current, false, true, -STEP_PX)
            }
        };
        if moved {
            self.relayout_workspace();
        }
    }

    /// Swap the currently active window directly with `target_address` — exchanging cells in-place on the
    /// same workspace, or exchanging workspaces and exact tree slots across workspaces/monitors.
    pub fn swap_window_with_active(&mut self, target_address: &str) -> bool {
        let Some(target_idx) = self.windows.iter().position(|w| w.address == target_address) else {
            return false;
        };
        let Some(active_addr) = self.focused_window_address() else {
            return self.focus_window_by_address(target_address);
        };
        if active_addr == target_address {
            return true;
        }
        let Some(active_idx) = self.windows.iter().position(|w| w.address == active_addr) else {
            return self.focus_window_by_address(target_address);
        };
        let ws_a = self.windows[active_idx].workspace.clone();
        let ws_b = self.windows[target_idx].workspace.clone();
        if ws_a == ws_b {
            if let Some(tree) = self.dwindle.get_mut(&ws_a).and_then(Option::as_mut) {
                crate::layout::swap_leaves(tree, &active_addr, target_address);
            }
        } else {
            self.windows[active_idx].workspace.clone_from(&ws_b);
            self.windows[target_idx].workspace.clone_from(&ws_a);
            self.windows[target_idx].minimised = false;
            if let Some(tree_a) = self.dwindle.get_mut(&ws_a).and_then(Option::as_mut) {
                crate::layout::replace_leaf(tree_a, &active_addr, target_address);
            }
            if let Some(tree_b) = self.dwindle.get_mut(&ws_b).and_then(Option::as_mut) {
                crate::layout::replace_leaf(tree_b, target_address, &active_addr);
            }
            // Keep space visibility aligned with whether each workspace is currently shown on an output.
            let a_visible = self.output_workspaces.values().any(|w| w == &ws_b);
            let b_visible = self.output_workspaces.values().any(|w| w == &ws_a);
            if !a_visible {
                self.space.unmap_elem(&self.windows[active_idx].window);
            }
            if b_visible {
                let win_b = self.windows[target_idx].window.clone();
                if self.space.element_location(&win_b).is_none() {
                    self.space.map_element(win_b, Point::default(), true);
                }
            }
            self.emit_event(&Event::WorkspaceChanged { workspace: self.active_workspace.clone() });
        }
        self.relayout_workspace();
        self.focus_window_by_address(target_address);
        true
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

    /// Take the keyboard away from the app that has it. smithay calls `focus_changed` for a new focus only, so the
    /// clipboard, the text input, and the menus would never hear of this.
    pub fn clear_keyboard_focus(&mut self) {
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.current_focus().is_some()
        {
            keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
            let seat = self.seat.clone();
            self.focus_changed(&seat, None);
        }
    }

    /// Clear keyboard & pointer focus, active grabs, and smooth-scroll state atomically on session lock (`M2`).
    pub fn clear_client_focus(&mut self) {
        self.active_grab = None;
        self.shift_held = false;
        self.border_cursor_override = None;
        self.smooth_scroller.cancel();
        let serial = SERIAL_COUNTER.next_serial();
        let time = InputTime::now();
        self.clear_keyboard_focus();
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.unset_grab(self, serial, time);
            pointer.motion(self, None, &MotionEvent { location: self.pointer_location, serial, time });
            pointer.frame(self);
        }
        self.tell_active_window(None);
        self.needs_redraw = true;
    }

    /// Focus a lock surface directly when locked.
    pub fn focus_lock_surface(&mut self, surface: &WlSurface) {
        if self.is_locked()
            && let Some(keyboard) = self.seat.get_keyboard()
        {
            keyboard.set_focus(
                self,
                Some(crate::handlers::KeyboardFocusTarget::Wayland(surface.clone())),
                SERIAL_COUNTER.next_serial(),
            );
        }
    }

    /// Refresh initial class, size bounds, auxiliary-tiny status, and `ext-foreign-toplevel-list-v1` metadata.
    pub fn refresh_window_metadata(&mut self, surface: &WlSurface) {
        let mut needs_relayout = false;
        let idx = self.windows.iter().position(|m| m.window.wl_surface().is_some_and(|s| s.id() == surface.id()));
        if let Some(idx) = idx {
            let is_floating = self.window_is_floating_child(&self.windows[idx]);
            let managed = &mut self.windows[idx];
            let app_id = managed.app_id();
            let title = managed.title();
            if managed.initial_class.is_empty() {
                managed.initial_class.clone_from(&app_id);
                if self.scratchpad_apps.contains(&app_id) {
                    needs_relayout = true;
                }
            }
            let bounds = managed.toplevel_size_bounds();
            if bounds != managed.last_size_bounds {
                managed.last_size_bounds = bounds;
                needs_relayout = true;
            }
            let tiny = managed.is_auxiliary_tiny();
            if tiny != managed.auxiliary_tiny {
                managed.auxiliary_tiny = tiny;
                needs_relayout = true;
            }
            if is_floating {
                let geo_sz = managed.window.geometry().size;
                if geo_sz != managed.last_floating_size && geo_sz.w > 0 && geo_sz.h > 0 {
                    managed.last_floating_size = geo_sz;
                    needs_relayout = true;
                }
            }
            if let Some(handle) = &managed.foreign_handle {
                handle.send_title(&title);
                handle.send_app_id(&app_id);
                handle.send_done();
            }
        }
        if !self.idle_inhibitors.is_empty() {
            self.sync_idle_inhibitors();
        }
        if needs_relayout {
            self.relayout_workspace();
        }
    }

    fn bump_focus_rank(&mut self) -> u64 {
        let rank = self.next_focus_rank;
        self.next_focus_rank = self.next_focus_rank.saturating_add(1);
        rank
    }
}

/// Map US-QWERTY ASCII characters, newlines, and tabs to `(linux_evdev_keycode, needs_shift)`.
const fn ascii_char_to_evdev(ch: char) -> Option<(u32, bool)> {
    Some(match ch {
        '\n' | '\r' => (28, false),
        '\t' => (15, false),
        ' ' => (57, false),
        '1' => (2, false),
        '!' => (2, true),
        '2' => (3, false),
        '@' => (3, true),
        '3' => (4, false),
        '#' => (4, true),
        '4' => (5, false),
        '$' => (5, true),
        '5' => (6, false),
        '%' => (6, true),
        '6' => (7, false),
        '^' => (7, true),
        '7' => (8, false),
        '&' => (8, true),
        '8' => (9, false),
        '*' => (9, true),
        '9' => (10, false),
        '(' => (10, true),
        '0' => (11, false),
        ')' => (11, true),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        'q' => (16, false),
        'Q' => (16, true),
        'w' => (17, false),
        'W' => (17, true),
        'e' => (18, false),
        'E' => (18, true),
        'r' => (19, false),
        'R' => (19, true),
        't' => (20, false),
        'T' => (20, true),
        'y' => (21, false),
        'Y' => (21, true),
        'u' => (22, false),
        'U' => (22, true),
        'i' => (23, false),
        'I' => (23, true),
        'o' => (24, false),
        'O' => (24, true),
        'p' => (25, false),
        'P' => (25, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        'a' => (30, false),
        'A' => (30, true),
        's' => (31, false),
        'S' => (31, true),
        'd' => (32, false),
        'D' => (32, true),
        'f' => (33, false),
        'F' => (33, true),
        'g' => (34, false),
        'G' => (34, true),
        'h' => (35, false),
        'H' => (35, true),
        'j' => (36, false),
        'J' => (36, true),
        'k' => (37, false),
        'K' => (37, true),
        'l' => (38, false),
        'L' => (38, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        '\\' => (43, false),
        '|' => (43, true),
        'z' => (44, false),
        'Z' => (44, true),
        'x' => (45, false),
        'X' => (45, true),
        'c' => (46, false),
        'C' => (46, true),
        'v' => (47, false),
        'V' => (47, true),
        'b' => (48, false),
        'B' => (48, true),
        'n' => (49, false),
        'N' => (49, true),
        'm' => (50, false),
        'M' => (50, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        _ => return None,
    })
}

/// Pure calculation of `(effective_scale, physical_viewport_offset)` for screen magnification.
#[must_use]
pub(crate) fn compute_magnifier_transform(
    raw_zoom: f64,
    locked: bool,
    out_geo: Rectangle<i32, Logical>,
    base_scale: f64,
    pointer_location: Point<f64, Logical>,
) -> (f64, Point<i32, Physical>) {
    let zoom = raw_zoom.clamp(1.0, 3.0);
    if zoom <= 1.001 || locked {
        return (base_scale, Point::from((0, 0)));
    }
    let eff_scale = base_scale * zoom;
    let lw = f64::from(out_geo.size.w.max(1));
    let lh = f64::from(out_geo.size.h.max(1));
    let view_w = lw / zoom;
    let view_h = lh / zoom;
    let px = (pointer_location.x - f64::from(out_geo.loc.x)).clamp(0.0, lw);
    let py = (pointer_location.y - f64::from(out_geo.loc.y)).clamp(0.0, lh);
    let ox = (px - view_w * 0.5).clamp(0.0, (lw - view_w).max(0.0));
    let oy = (py - view_h * 0.5).clamp(0.0, (lh - view_h).max(0.0));
    #[allow(clippy::cast_possible_truncation)]
    let dx = -(ox * eff_scale).round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let dy = -(oy * eff_scale).round() as i32;
    (eff_scale, Point::from((dx, dy)))
}

#[cfg(test)]
mod magnifier_tests {
    use super::*;

    #[test]
    fn magnifier_identity_at_one_or_when_locked() {
        let geo = Rectangle::new((0, 0).into(), (1280, 800).into());
        assert_eq!(compute_magnifier_transform(1.0, false, geo, 2.0, (640.0, 400.0).into()), (2.0, (0, 0).into()));
        assert_eq!(compute_magnifier_transform(2.5, true, geo, 2.0, (640.0, 400.0).into()), (2.0, (0, 0).into()));
    }

    #[test]
    fn magnifier_tracks_pointer_and_clamps_to_output_edges() {
        let geo = Rectangle::new((1280, 0).into(), (1280, 800).into());
        // Top-left corner of second output -> origin stays at (0, 0).
        assert_eq!(compute_magnifier_transform(2.0, false, geo, 1.0, (1280.0, 0.0).into()), (2.0, (0, 0).into()));
        // Center of second output -> viewport origin is (320, 200) logical -> (-640, -400) physical at 2.0x.
        assert_eq!(
            compute_magnifier_transform(2.0, false, geo, 1.0, (1920.0, 400.0).into()),
            (2.0, (-640, -400).into())
        );
        // Bottom-right corner of second output -> viewport clamps to (640, 400) logical -> (-1280, -800) physical.
        assert_eq!(
            compute_magnifier_transform(2.0, false, geo, 1.0, (2560.0, 800.0).into()),
            (2.0, (-1280, -800).into())
        );
    }
}
