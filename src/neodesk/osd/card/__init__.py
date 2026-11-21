"""The OSD's card on screen. The GTK versions are chosen here, before its module imports from ``gi.repository``."""

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
gi.require_version("Pango", "1.0")
