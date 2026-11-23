"""The All applications overlay: search, sort and category chips over a grid of app tiles.

Right-click (or the Menu key) on a tile offers Open, Add to/Remove from favorites, Pin to/Unpin from dock and
Uninstall… (with a confirmation bar; not offered for system apps). The star at the bottom flips the card to the
same view showing only favourites, and back.
"""

import dataclasses
import functools
import threading
from collections.abc import Callable, Sequence

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import app_state, config, desktop_entries, launching, paths  # noqa: E402
from neodesk.all_apps import model  # noqa: E402
from neodesk.dock import pins  # noqa: E402
from neodesk.launcher.ranking import USAGE_FILE, Usage  # noqa: E402
from neodesk.settings.backends import packages  # noqa: E402
from neodesk.ui import a11y, flip, glass, overlay  # noqa: E402

SHEET_WIDTH_PX = 840  # the card's width; its height follows what it holds (the grid's rows, the controls, the footer)
GRID_COLUMNS = 6
# Rows of tiles in view: the grid's scroller is exactly this many rows tall, so every tile in view shows its label.
# (The card was 620 px tall with the grid taking what was left, 3.7 rows: the fourth row's labels were cut off.)
GRID_ROWS = 4
SECONDARY_BUTTON = 3
CSS = """
.allapps-footer { border-top: 1px solid rgba(255, 255, 255, 0.12); padding-top: 10px; }
.allapps-star { background: none; border: none; min-width: 40px; min-height: 40px; }
.allapps-confirm { border-radius: 14px; padding: 10px 14px; background: rgba(232, 115, 124, 0.14);
                   border: 1px solid rgba(232, 115, 124, 0.55); }
.allapps-danger { background: #e8737c; color: #1a0f12; border-radius: 999px; padding: 4px 14px; }
"""


def _tile_key(app: desktop_entries.App) -> tuple[object, ...]:
    """``app`` by value: a tile (and the click and menu it holds) can be kept for an app that compares equal.

    App's icon is a GIO object, compared by identity, and every read makes new ones; its string form is its value.
    """
    fields = dataclasses.replace(app, icon=None)
    return (fields, app.icon.to_string() if app.icon is not None else None)


class AllApps:
    """The overlay; ``open`` refreshes the app list and shows the front (all apps) side."""

    def __init__(
        self,
        dirs: paths.XdgDirs,
        on_pins_changed: Callable[[tuple[str, ...]], None],
        launch: Callable[[str], None] = launching.launch_app,
        uninstall: Callable[[packages.PackageInfo], None] = packages.uninstall,
    ) -> None:
        """Build the (hidden) overlay; ``on_pins_changed`` is told the new pin list after Pin/Unpin."""
        self.dirs = dirs
        self.on_pins_changed = on_pins_changed
        self.launch = launch
        self.uninstall_package = uninstall
        self.favorites = app_state.Favorites(dirs.state_dir / app_state.FAVORITES_FILE)
        self.usage = Usage(dirs.state_dir / USAGE_FILE)
        self.apps: list[desktop_entries.App] = []
        self.apps_stale = True  # the installed apps changed since ``apps`` was read (GIO says when)
        self._app_monitor = Gio.AppInfoMonitor.get()  # kept: GIO stops telling once it is dropped
        self._app_monitor.connect("changed", self._apps_changed)
        self.packages: dict[str, packages.PackageInfo] = {}
        self._catalogued: tuple[str, ...] | None = None  # the desktop files ``packages`` was (or is being) read for
        self.query = ""
        self.category = model.ALL
        self.sort = model.Sort.NAME
        self.surface = overlay.Overlay("neodesk-all-apps", "All applications")
        provider = Gtk.CssProvider()
        provider.load_from_string(CSS)
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        self.front = _Face(self, favorites_only=False)
        self.back = _Face(self, favorites_only=True)
        self.card = flip.FlipCard(self.front.root, self.back.root)
        self.card.set_size_request(SHEET_WIDTH_PX, -1)
        self.surface.set_child(self.card)
        # Esc closes it from anywhere on the sheet: the focused search field swallowed it in the bubble phase, so Esc
        # never closed All applications. Taken first, in the capture phase (a menu has its own surface and keys).
        escape = Gtk.EventControllerKey(propagation_phase=Gtk.PropagationPhase.CAPTURE)
        escape.connect("key-pressed", self._key_pressed)
        self.surface.window.add_controller(escape)

    @property
    def is_open(self) -> bool:
        """Whether the overlay is showing."""
        return self.surface.is_open

    def _key_pressed(self, _c: Gtk.EventControllerKey, keyval: int, _code: int, _state: Gdk.ModifierType) -> bool:
        if keyval == Gdk.KEY_Escape:
            self.close()
            return True
        return False

    def prepare(self) -> None:
        """Do the first open's slow work in advance (the warm host calls this once it has started).

        Building the grid, realizing the window, loading the app icons and laying it all out took ~0.6 s the
        first time; done here, opening takes as long as every later open (~50 ms).
        """
        self._read_apps()
        self.refresh()
        self.surface.window.realize()
        display = self.surface.window.get_display()
        icons = Gtk.IconTheme.get_for_display(display)
        scale = self.surface.window.get_scale_factor()
        for app in self.apps:
            if app.icon is not None:
                icons.lookup_by_gicon(
                    app.icon, glass.TILE_ICON_PX, scale, Gtk.TextDirection.NONE, Gtk.IconLookupFlags.PRELOAD
                )
        root = self.surface.window.get_child()
        if root is not None:
            root.measure(Gtk.Orientation.HORIZONTAL, -1)

    def _apps_changed(self, *_args: object) -> None:
        self.apps_stale = True
        if self.is_open:  # an app installed or removed while the overlay shows appears or goes at once
            self._read_apps()
            self.refresh()

    def _read_apps(self) -> None:
        """Read the installed apps, and their packages in the background (once per set of desktop files)."""
        self.apps, self.apps_stale = desktop_entries.installed(), False
        files = tuple(a.filename for a in self.apps)
        if files == self._catalogued:
            return
        self._catalogued = files
        threading.Thread(
            target=lambda: GLib.idle_add(self._packages_ready, files, packages.catalogue(files)), daemon=True
        ).start()

    def open(self) -> None:
        """Show the All applications side with the current app list and an empty search."""
        if self.apps_stale:
            self._read_apps()
        self.query = ""
        for face in (self.front, self.back):
            face.search.set_text("")  # last time's search would otherwise filter the new list
        self.card.reduced_motion = config.load(self.dirs.config_file).appearance.animations != "full"
        if self.card.showing_back:
            self.card.reduced_motion, motion = True, self.card.reduced_motion
            self.card.flip()
            self.card.reduced_motion = motion
        self.refresh()
        self.surface.open()
        self.front.search.grab_focus()

    def close(self) -> None:
        """Hide the overlay."""
        self.surface.close()

    def toggle(self) -> bool:
        """Open or close; returns whether it is now open."""
        if self.is_open:
            self.close()
            return False
        self.open()
        return True

    def _packages_ready(self, files: tuple[str, ...], found: dict[str, packages.PackageInfo]) -> bool:
        if files != self._catalogued:  # read for an app list that has changed since; the newer read follows
            return False
        self.packages = found
        if self.sort == model.Sort.LARGEST:
            self.refresh()
        return False

    @property
    def shown(self) -> _Face:
        """The side of the card that is facing the user (the one being typed in)."""
        return self.back if self.card.showing_back else self.front

    def refresh(self) -> None:
        """Rebuild both faces from the current search, category, sort and favourites."""
        for face in (self.front, self.back):
            face.sync()
        self._fit_rows()

    def _fit_rows(self) -> None:
        """Make both faces' grids GRID_ROWS whole rows tall, as tall as the tiles are now (the text size sets that).

        Every tile is as tall as the tallest (the grid is homogeneous); with no tile on either face the height stays.
        """
        faces = (self.front, self.back)
        tiles = [(tile, face.grid.get_row_spacing()) for face in faces if (tile := face.grid.get_first_child())]
        if not tiles:
            return
        tile, spacing = tiles[0]
        height = GRID_ROWS * (tile.measure(Gtk.Orientation.VERTICAL, -1)[1] + spacing) - spacing  # none under the last
        for face in faces:
            scroller = face.scroller
            if scroller.get_max_content_height() != height or scroller.get_min_content_height() != height:
                scroller.set_min_content_height(-1)  # GTK keeps min <= max at every step
                scroller.set_max_content_height(height)
                scroller.set_min_content_height(height)

    def flip(self) -> None:
        """Turn the card to the other side (its search takes the keyboard once it faces the user)."""
        # The side it turns to, decided before turning: with reduced motion the turn is instant, and deciding after it
        # gave the keyboard to the side now hidden, where typing was ignored.
        target = self.front if self.card.showing_back else self.back
        self.card.flip()
        GLib.timeout_add(flip.HALF_TURN_MS, lambda: target.search.grab_focus() or False)

    def pinned(self) -> tuple[str, ...]:
        """The configured pin list."""
        return config.load(self.dirs.config_file).dock.pinned

    def set_pinned(self, pinned: Sequence[str]) -> None:
        """Save a new pin list and tell the dock."""
        cfg = config.load(self.dirs.config_file)
        config.write(config.with_value(cfg, "dock", "pinned", tuple(pinned)), self.dirs.config_file)
        self.on_pins_changed(tuple(pinned))

    def info(self, app: desktop_entries.App) -> packages.PackageInfo | None:
        """Package details once looked up (None until then)."""
        return self.packages.get(app.filename)

    def open_app(self, app: desktop_entries.App) -> None:
        """Launch ``app`` and close the overlay."""
        self.close()
        self.launch(app.filename)
        self.usage.record(f"app:{app.id}")


class _Face:
    """One side of the card: the same controls, showing all apps or only favourites."""

    def __init__(self, owner: AllApps, *, favorites_only: bool) -> None:
        self.owner = owner
        self.favorites_only = favorites_only
        title = "Favorites" if favorites_only else "All applications"
        self.root, body = glass.sheet(title)
        controls = Gtk.Box(spacing=12)
        self.search = Gtk.SearchEntry(placeholder_text=f"Search {title.lower()}", hexpand=True)
        a11y.name(self.search, f"Search {title.lower()}")
        self.search.connect("search-changed", self._searched)
        controls.append(self.search)
        self.sort_menu = Gtk.DropDown.new_from_strings([s.value for s in model.Sort])
        a11y.name(self.sort_menu, "Sort")
        self.sort_menu.connect("notify::selected", self._sorted)
        controls.append(Gtk.Label(label="Sort"))
        controls.append(self.sort_menu)
        body.append(controls)
        self.chips = Gtk.Box(spacing=6)
        a11y.name(self.chips, "Filter by category")
        self.chip_buttons: dict[str, Gtk.ToggleButton] = {}
        for category in model.CATEGORIES:
            chip = glass.chip(
                category, active=category == model.ALL, on_toggled=functools.partial(self._chose, category)
            )
            self.chip_buttons[category] = chip
            self.chips.append(chip)
        body.append(self.chips)
        self.confirm = Gtk.Box(spacing=12, visible=False)
        self.confirm.add_css_class("allapps-confirm")
        body.append(self.confirm)
        self.grid = Gtk.FlowBox(
            max_children_per_line=GRID_COLUMNS,
            min_children_per_line=GRID_COLUMNS,
            homogeneous=True,
            selection_mode=Gtk.SelectionMode.NONE,
            valign=Gtk.Align.START,
        )
        self.scroller = Gtk.ScrolledWindow(
            child=self.grid, hscrollbar_policy=Gtk.PolicyType.NEVER, propagate_natural_height=True
        )
        # Shown when nothing matches, at the foot of the (empty) grid: the card keeps its height.
        self.empty = Gtk.Label(label="", visible=False, valign=Gtk.Align.END, halign=Gtk.Align.CENTER, can_target=False)
        area = Gtk.Overlay(child=self.scroller)
        area.add_overlay(self.empty)
        body.append(area)
        footer = Gtk.Box(halign=Gtk.Align.CENTER)
        footer.add_css_class("allapps-footer")
        # Where the button goes: back to all apps, or to the favourites (a solid star in every icon theme; some
        # themes draw "non-starred" at a third of the opacity, which is near-invisible on glass).
        self.star = Gtk.Button(icon_name="view-app-grid-symbolic" if favorites_only else "starred-symbolic")
        self.star.add_css_class("allapps-star")
        self.star.add_css_class("accent-text")
        a11y.name(self.star, "Show all applications" if favorites_only else "Show favorites")
        self.star.connect("clicked", lambda *_: owner.flip())
        footer.append(self.star)
        body.append(footer)
        self.tiles: list[tuple[Gtk.Button, desktop_entries.App]] = []

    def _searched(self, entry: Gtk.SearchEntry) -> None:
        # Only the side being typed in sets the query. The hidden side's entry is a copy (see sync), and GTK
        # reports its change ~150 ms later; letting that through wrote an older query back over the entry
        # being typed in, which also put the cursor back at the start.
        if self is not self.owner.shown:
            return
        self.owner.query = entry.get_text()
        self.owner.refresh()

    def _sorted(self, *_args: object) -> None:
        self.owner.sort = list(model.Sort)[self.sort_menu.get_selected()]
        self.owner.refresh()

    def _chose(self, category: str) -> None:
        if self.owner.category == category and not self.chip_buttons[category].get_active():
            self.chip_buttons[category].set_active(True)  # a chip cannot be turned off by clicking it again
            return
        if self.chip_buttons[category].get_active():
            self.owner.category = category
            self.owner.refresh()

    def sync(self) -> None:
        """Show the owner's state on this face and rebuild the grid."""
        if self.search.get_text() != self.owner.query:
            self.search.set_text(self.owner.query)
        index = list(model.Sort).index(self.owner.sort)
        if self.sort_menu.get_selected() != index:
            self.sort_menu.set_selected(index)
        for category, chip in self.chip_buttons.items():
            if chip.get_active() != (category == self.owner.category):
                chip.set_active(category == self.owner.category)
        shown = model.visible(
            self.owner.apps,
            self.owner.query,
            self.owner.category,
            favorites_only=self.favorites_only,
            favorites=lambda app_id: app_id in self.owner.favorites,
        )
        apps = model.ordered(shown, self.owner.sort, self.owner.usage, self.owner.packages)
        if [_tile_key(app) for app in apps] == [_tile_key(app) for _tile, app in self.tiles]:
            # the same tiles in the same order: keep them (rebuilding ~100 tiles on every open blocked the host)
            self.tiles = [(tile, app) for (tile, _old), app in zip(self.tiles, apps, strict=True)]
            self._show_empty(shown)
            return
        while (child := self.grid.get_first_child()) is not None:
            self.grid.remove(child)
        self.tiles = []
        for app in apps:
            tile = glass.tile(app.name, app.icon, functools.partial(self.owner.open_app, app))
            self._add_menu(tile, app)
            self.grid.append(tile)
            self.tiles.append((tile, app))
        self._show_empty(shown)

    def _show_empty(self, shown: Sequence[desktop_entries.App]) -> None:
        if not shown:
            no_favorites = self.favorites_only and not self.owner.favorites.ids
            self.empty.set_label(
                "No favorites yet: right-click an app and choose Add to favorites"
                if no_favorites
                else "No applications match these filters"
            )
        self.empty.set_visible(not shown)

    def _add_menu(self, tile: Gtk.Button, app: desktop_entries.App) -> None:
        click = Gtk.GestureClick(button=SECONDARY_BUTTON)
        click.connect("released", lambda *_: self.menu_for(tile, app).popup())
        tile.add_controller(click)
        keys = Gtk.EventControllerKey()

        def key(_c: Gtk.EventControllerKey, keyval: int, _code: int, state: Gdk.ModifierType) -> bool:
            shift_f10 = keyval == Gdk.KEY_F10 and bool(state & Gdk.ModifierType.SHIFT_MASK)
            if keyval == Gdk.KEY_Menu or shift_f10:
                self.menu_for(tile, app).popup()
                return True
            return False

        keys.connect("key-pressed", key)
        tile.add_controller(keys)

    def menu_items(self, app: desktop_entries.App) -> list[glass.MenuItem]:
        """The context menu entries for ``app``, reflecting its current state."""
        owner = self.owner
        favorite = app.id in owner.favorites
        pinned_now = pins.is_pinned(owner.pinned(), app.id, owner.apps)
        info = owner.info(app)
        removable = info is not None and info.removable

        def toggle_favorite() -> None:
            owner.favorites.toggle(app.id)
            owner.refresh()

        def toggle_pin() -> None:
            current = owner.pinned()
            owner.set_pinned(
                pins.unpin(current, app.id, owner.apps) if pinned_now else pins.pin(current, app.id, owner.apps)
            )

        uninstall_label = "Uninstall…" if info is None or removable else "System app — cannot uninstall"
        return [
            glass.MenuItem("Open", "document-open-symbolic", lambda: owner.open_app(app)),
            glass.MenuItem(
                "Remove from favorites" if favorite else "Add to favorites",
                "starred-symbolic" if favorite else "non-starred-symbolic",
                toggle_favorite,
            ),
            glass.MenuItem("Unpin from dock" if pinned_now else "Pin to dock", "view-pin-symbolic", toggle_pin),
            glass.MenuItem(uninstall_label, "user-trash-symbolic", lambda: self.ask_uninstall(app), enabled=removable),
        ]

    def menu_for(self, tile: Gtk.Button, app: desktop_entries.App) -> Gtk.Popover:
        """A fresh context menu for ``app`` under ``tile``."""
        return glass.context_menu(tile, app.name, self.menu_items(app))

    def ask_uninstall(self, app: desktop_entries.App) -> None:
        """Show the confirmation bar for removing ``app``."""
        while (child := self.confirm.get_first_child()) is not None:
            self.confirm.remove(child)
        self.confirm.append(Gtk.Label(label=f"Uninstall {app.name}?", hexpand=True, xalign=0))
        cancel = Gtk.Button(label="Cancel")
        cancel.connect("clicked", lambda *_: self.confirm.set_visible(False))
        confirm = Gtk.Button(label="Uninstall")
        confirm.add_css_class("allapps-danger")
        confirm.connect("clicked", lambda *_: self._uninstall(app))
        self.confirm.append(cancel)
        self.confirm.append(confirm)
        self.confirm.set_visible(True)
        confirm.grab_focus()

    def _uninstall(self, app: desktop_entries.App) -> None:
        owner = self.owner
        info = owner.info(app)
        self.confirm.set_visible(False)
        if info is None:
            return
        try:
            owner.uninstall_package(info)
        except packages.UninstallError as err:
            self._show_error(str(err))
            return
        owner.favorites.discard(app.id)
        current = owner.pinned()
        if pins.is_pinned(current, app.id, owner.apps):
            owner.set_pinned(pins.unpin(current, app.id, owner.apps))
        owner.apps = [a for a in owner.apps if a.id != app.id]
        owner.refresh()

    def _show_error(self, message: str) -> None:
        while (child := self.confirm.get_first_child()) is not None:
            self.confirm.remove(child)
        self.confirm.append(Gtk.Label(label=message, hexpand=True, xalign=0, wrap=True))
        dismiss = Gtk.Button(label="OK")
        dismiss.connect("clicked", lambda *_: self.confirm.set_visible(False))
        self.confirm.append(dismiss)
        self.confirm.set_visible(True)
