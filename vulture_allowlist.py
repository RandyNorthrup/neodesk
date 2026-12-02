"""Names vulture cannot see being used; each group says why it is live.

Run by vulture only (listed in [tool.vulture] paths); never imported at runtime.
"""

from neodesk.bar.thumbnails import Thumbnail
from neodesk.bar.traymenu import Menu, MenuItem
from neodesk.config import ExplorerConfig
from neodesk.ui import layer_shell
from neodesk.viewer.app import ViewerApp
from neodesk.warm import WarmHost
from tests import systemd_user_template

# Members mirror gtk4-layer-shell's enums one-to-one; callers pick them and init()/anchor() map them by value.
LAYERS = (layer_shell.Layer.BACKGROUND, layer_shell.Layer.BOTTOM, layer_shell.Layer.TOP)
KEYBOARD_MODES = (layer_shell.Keyboard.EXCLUSIVE, layer_shell.Keyboard.ON_DEMAND)
EDGES = (layer_shell.Edge.LEFT, layer_shell.Edge.RIGHT, layer_shell.Edge.TOP, layer_shell.Edge.BOTTOM)

# GObject virtual functions, called by GTK: when the application activates or is given files, and to size and lay
# out a widget.
VFUNCS = (
    WarmHost.do_activate,
    ViewerApp.do_open,
    Thumbnail.do_measure,
    Menu.do_size_allocate,
    MenuItem.do_size_allocate,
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
