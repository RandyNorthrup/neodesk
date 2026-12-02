"""Names vulture cannot see being used; each group says why it is live.

Run by vulture only (listed in [tool.vulture] paths); never imported at runtime.
"""

from neodesk.config import (
    AppearanceConfig,
    BarConfig,
    DockConfig,
    ExplorerConfig,
    NetworkConfig,
    NotificationsConfig,
    SearchConfig,
    WallpaperConfig,
)
from neodesk.desktop_entries import App
from neodesk.osd.audio import Device
from neodesk.switcher import model as switcher_model
from neodesk.viewer.app import ViewerApp
from neodesk.viewer.window import ZoomPicture
from tests import systemd_user_template
from tests.integration.bar_native import DeviceInfo
from tests.ui import layer_shell

# Members mirror gtk4-layer-shell's enums one-to-one; callers pick them and init()/anchor() map them by value.
LAYERS = (layer_shell.Layer.BACKGROUND, layer_shell.Layer.BOTTOM, layer_shell.Layer.TOP)
KEYBOARD_MODES = (layer_shell.Keyboard.EXCLUSIVE, layer_shell.Keyboard.ON_DEMAND)
EDGES = (layer_shell.Edge.LEFT, layer_shell.Edge.RIGHT, layer_shell.Edge.TOP, layer_shell.Edge.BOTTOM)

# GObject virtual functions and GTK settings properties, called/read by GTK at runtime.
VFUNCS = (ViewerApp.do_activate, ViewerApp.do_open, ZoomPicture.do_measure)

# Config schema fields validated/documented by Python `neodesk config check|show` and read by the native Rust binaries.
NATIVE_CONFIG_SETTINGS = (
    AppearanceConfig.glass_opacity,
    AppearanceConfig.glass_blur,
    SearchConfig.indexed_folders,
    SearchConfig.excluded_folders,
    SearchConfig.web_suggestions,
    SearchConfig.browser_history,
    SearchConfig.browsers,
    DockConfig.wake_key,
    DockConfig.wake_on_approach,
    DockConfig.wake_distance,
    DockConfig.arc_spacing,
    DockConfig.magnify,
    DockConfig.magnification,
    DockConfig.animation_speed,
    WallpaperConfig.per_monitor,
    WallpaperConfig.slideshow_folder,
    WallpaperConfig.slideshow_minutes,
    NotificationsConfig.position,
    NotificationsConfig.timeout_seconds,
    NotificationsConfig.history,
    NetworkConfig.open_login_pages,
    BarConfig.clock_click,
    BarConfig.bluetooth_click,
    BarConfig.bluetooth_right_click,
    BarConfig.network_click,
    BarConfig.volume_click,
    BarConfig.battery_click,
    BarConfig.preview_width,
    BarConfig.preview_wallpaper,
    BarConfig.preview_wallpaper_fit,
    BarConfig.preview_background,
)


# Fields kept on shared models for conformance tests or WirePlumber/BlueZ probes.
def _model_fields(app: App, device: Device, info: DeviceInfo) -> object:
    return (app.filename, app.match_fields, device.codec, info.rssi)


MODEL_FIELDS = (
    _model_fields,
    switcher_model.SIDE_MARGIN,
    switcher_model.TOP_MARGIN,
    switcher_model.HEADER_GAP,
    switcher_model.LIST_WIDTH,
    switcher_model.GALLERY_MAX_FRACTION,
    switcher_model.View.LIST,
)

# [explorer]'s settings are read by File Explorer itself (Rust, crates/neodesk-explorer); the Python schema validates
# and documents them for `neodesk config check|show`, and reads only the ones the Python side needs.
EXPLORER_SETTINGS = (
    ExplorerConfig.date_format,
    ExplorerConfig.startup_pages,
    ExplorerConfig.show_quick_access_widget,
    ExplorerConfig.show_drives_widget,
    ExplorerConfig.show_favorites_widget,
    ExplorerConfig.show_status_bar,
    ExplorerConfig.default_layout,
    ExplorerConfig.default_sort,
    ExplorerConfig.default_sort_descending,
    ExplorerConfig.default_sort_priority,
    ExplorerConfig.details_auto_size_columns,
    ExplorerConfig.show_size_column,
    ExplorerConfig.show_type_column,
    ExplorerConfig.show_date_column,
    ExplorerConfig.show_date_deleted_column,
    ExplorerConfig.show_original_path_column,
    ExplorerConfig.show_path_column,
    ExplorerConfig.name_column_width,
    ExplorerConfig.date_modified_column_width,
    ExplorerConfig.type_column_width,
    ExplorerConfig.size_column_width,
    ExplorerConfig.date_deleted_column_width,
    ExplorerConfig.original_path_column_width,
    ExplorerConfig.path_column_width,
    ExplorerConfig.column_order,
    ExplorerConfig.show_file_extensions,
    ExplorerConfig.show_thumbnails,
    ExplorerConfig.open_files_with_single_click,
    ExplorerConfig.open_folders_with_single_click,
    ExplorerConfig.delete_confirmation,
    ExplorerConfig.show_file_extension_warning,
    ExplorerConfig.size_format,
    ExplorerConfig.show_pinned_section,
    ExplorerConfig.show_favorites_section,
    ExplorerConfig.show_drives_section,
    ExplorerConfig.pinned_section_expanded,
    ExplorerConfig.favorites_section_expanded,
    ExplorerConfig.drives_section_expanded,
    ExplorerConfig.sidebar_expanded,
    ExplorerConfig.status_bar_item_count,
    ExplorerConfig.status_center_visibility,
    ExplorerConfig.open_tab_in_existing_window,
    ExplorerConfig.details_view_size,
    ExplorerConfig.grid_view_size,
    ExplorerConfig.sync_folder_preferences,
    ExplorerConfig.quick_access_widget_expanded,
    ExplorerConfig.drives_widget_expanded,
    ExplorerConfig.favorites_widget_expanded,
)

# dbusmock reads a template's SYSTEM_BUS and calls its methods by their D-Bus names.
SYSTEMD_TEMPLATE = (
    systemd_user_template.SYSTEM_BUS,
    systemd_user_template.Subscribe,
    systemd_user_template.ResetFailedUnit,
)
