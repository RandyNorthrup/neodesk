"""Names vulture cannot see being used; each group says why it is live.

Run by vulture only (listed in [tool.vulture] paths); never imported at runtime.
"""

from neodesk.bar.thumbnails import Thumbnail
from neodesk.bar.traymenu import Menu, MenuItem
from neodesk.ui import layer_shell
from neodesk.viewer.app import ViewerApp
from neodesk.warm import WarmHost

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
