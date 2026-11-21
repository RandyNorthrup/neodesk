"""Typed access to gtk4-layer-shell, the only NeoDesk module that touches the untyped library.

gtk4-layer-shell has no type stubs, so this module is the typed boundary around it. The library must be loaded
before libwayland-client, which means the process has to start with it in ``LD_PRELOAD``; ``ensure_preloaded``
re-executes the process with it and then removes it from the environment so launched apps do not inherit it.
"""

import enum
import importlib
import os
import sys
from typing import TYPE_CHECKING, Any

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gtk4LayerShell", "1.0")

if TYPE_CHECKING:
    from gi.repository import Gtk

LIBRARY = "/usr/lib/libgtk4-layer-shell.so"
# The background of a surface that only catches clicks (a click outside a flyout or the open dock closes it). A
# fully transparent GTK window gives the compositor nothing to show: Hyprland never maps it, and the click falls
# through to whatever is underneath. One step of alpha (1/255) is invisible and makes it a surface.
CATCHER_BACKGROUND = "rgba(0, 0, 0, 0.004)"
PRELOAD_VAR = "LD_PRELOAD"

_lib: Any = importlib.import_module("gi.repository.Gtk4LayerShell")


class Layer(enum.Enum):
    """Stacking layers, bottom to top."""

    BACKGROUND = "BACKGROUND"
    BOTTOM = "BOTTOM"
    TOP = "TOP"
    OVERLAY = "OVERLAY"


class Edge(enum.Enum):
    """Screen edges a surface can be anchored to."""

    LEFT = "LEFT"
    RIGHT = "RIGHT"
    TOP = "TOP"
    BOTTOM = "BOTTOM"


class Keyboard(enum.Enum):
    """Whether the surface takes keyboard focus."""

    NONE = "NONE"
    EXCLUSIVE = "EXCLUSIVE"
    ON_DEMAND = "ON_DEMAND"


def ensure_preloaded() -> None:
    """Re-exec this process with the library preloaded if it is not, then drop it for child processes."""
    if LIBRARY not in os.environ.get(PRELOAD_VAR, "").split(":"):
        env = dict(os.environ)
        env[PRELOAD_VAR] = ":".join(filter(None, [LIBRARY, env.get(PRELOAD_VAR, "")]))
        # Re-exec of our own interpreter with our own arguments: no outside input reaches the command line.
        os.execve(sys.executable, [sys.executable, *sys.orig_argv[1:]], env)  # noqa: S606  # nosec B606
    remaining = [p for p in os.environ[PRELOAD_VAR].split(":") if p and p != LIBRARY]
    if remaining:
        os.environ[PRELOAD_VAR] = ":".join(remaining)
    else:
        del os.environ[PRELOAD_VAR]


def is_supported() -> bool:
    """Whether the compositor implements wlr-layer-shell."""
    return bool(_lib.is_supported())


def init(window: Gtk.Window, namespace: str, layer: Layer, keyboard: Keyboard) -> None:
    """Turn ``window`` (not yet realized) into a layer surface."""
    _lib.init_for_window(window)
    _lib.set_namespace(window, namespace)
    _lib.set_layer(window, getattr(_lib.Layer, layer.value))
    _lib.set_keyboard_mode(window, getattr(_lib.KeyboardMode, keyboard.value))


def anchor(window: Gtk.Window, edges: set[Edge], margins: dict[Edge, int] | None = None) -> None:
    """Anchor ``window`` to ``edges`` (all others unanchored) with optional margins in logical pixels."""
    for edge in Edge:
        _lib.set_anchor(window, getattr(_lib.Edge, edge.value), edge in edges)
        _lib.set_margin(window, getattr(_lib.Edge, edge.value), (margins or {}).get(edge, 0))


def cover_others(window: Gtk.Window) -> None:
    """Ignore other surfaces' reserved zones (the bar) and cover the whole output."""
    _lib.set_exclusive_zone(window, -1)


def reserve_space(window: Gtk.Window) -> None:
    """Keep windows out of this surface's strip (a bar): the compositor tiles them beside it."""
    _lib.auto_exclusive_zone_enable(window)


def set_keyboard(window: Gtk.Window, keyboard: Keyboard) -> None:
    """Change whether ``window`` takes keyboard focus."""
    _lib.set_keyboard_mode(window, getattr(_lib.KeyboardMode, keyboard.value))


def set_layer(window: Gtk.Window, layer: Layer) -> None:
    """Move a layer surface to another layer (e.g. above a full-screen click catcher)."""
    _lib.set_layer(window, getattr(_lib.Layer, layer.value))


def set_monitor(window: Gtk.Window, monitor: object) -> None:
    """Put ``window`` on ``monitor`` (a Gdk.Monitor; None lets the compositor choose)."""
    _lib.set_monitor(window, monitor)
