"""Settings, Apps > Installed apps: search, sort and filter; Uninstall; Modify through a per-user override."""

import subprocess
import time
from collections.abc import Callable, Sequence

from neodesk import app_overrides, desktop_entries
from neodesk.settings import controls as c
from neodesk.settings.backends import packages

APPS_SHOWN = 40
FALLBACK_ICON = "application-x-executable"  # an app whose entry names no icon
CATALOGUE_TTL_S = 30.0
SORTS = {"name": "Name", "size": "Size (largest first)", "source": "Where it came from"}
FILTERS = {
    "all": "All apps",
    "removable": "Apps you can uninstall",
    "modified": "Apps you modified",
    "flatpak": "Flatpak apps",
}
SOURCE_LABELS = {
    packages.Source.REPOSITORY: "Arch repositories",
    packages.Source.FOREIGN: "AUR or local package",
    packages.Source.FLATPAK: "Flatpak",
    packages.Source.UNKNOWN: "Not from a package",
}
MB = 1_000_000

type Catalogue = Callable[[Sequence[str]], dict[str, packages.PackageInfo]]
type Uninstall = Callable[[packages.PackageInfo], None]


def size_text(info: packages.PackageInfo) -> str:
    """A package size for people."""
    return f" · {info.size_bytes / MB:.0f} MB" if info.size_bytes else ""


class InstalledAppsPage:
    """The page's settings and their backends."""

    def __init__(
        self,
        overrides: app_overrides.Overrides,
        apps: Callable[[], list[desktop_entries.App]] = desktop_entries.installed,
        catalogue: Catalogue = packages.catalogue,
        uninstall: Uninstall = packages.uninstall,
    ) -> None:
        """Defaults read the real system."""
        self.overrides, self.apps, self.catalogue, self.uninstall = overrides, apps, catalogue, uninstall
        self.query, self.sort, self.filter = "", "name", "all"
        self.selected = ""
        self.confirming = ""  # the app whose Uninstall was pressed once
        self._info: dict[str, packages.PackageInfo] = {}
        self._read_at = -CATALOGUE_TTL_S

    def info(self) -> dict[str, packages.PackageInfo]:
        """What installed each app (cached: pacman is slow to ask for every app)."""
        if time.monotonic() - self._read_at > CATALOGUE_TTL_S:
            try:
                self._info = self.catalogue([a.filename for a in self.apps()])
            except (OSError, subprocess.TimeoutExpired) as err:  # pacman missing or too slow
                raise c.SettingError(str(err)) from err
            self._read_at = time.monotonic()
        return self._info

    def modified(self, app_id: str) -> bool:
        """Whether ``app_id`` has an override (an unreadable one is the page's message)."""
        try:
            return self.overrides.modified(app_id)
        except app_overrides.OverrideError as err:
            raise c.SettingError(str(err)) from err

    def shown(self) -> list[desktop_entries.App]:
        """Apps matching the search and filter, sorted."""
        info = self.info()
        words = self.query.lower().split()
        unknown = packages.PackageInfo(packages.Source.UNKNOWN, None, None, system=False)
        found = []
        for app in self.apps():
            text = f"{app.name} {app.id} {' '.join(app.keywords)}".lower()
            meta = info.get(app.filename, unknown)
            keep = {
                "all": True,
                "removable": meta.removable,
                "modified": self.modified(app.id),
                "flatpak": meta.source == packages.Source.FLATPAK,
            }[self.filter]
            if keep and all(w in text for w in words):
                found.append(app)
        if self.sort == "size":
            found.sort(key=lambda a: -(info.get(a.filename, unknown).size_bytes or 0))
        elif self.sort == "source":
            order = list(packages.Source)  # repositories, then AUR, Flatpak, the rest
            found.sort(key=lambda a: (order.index(info.get(a.filename, unknown).source), a.name.lower()))
        return found[:APPS_SHOWN]

    def rows(self) -> list[c.Row]:
        """Each app with Modify and (when possible) Uninstall."""
        info = self.info()
        rows = []
        for app in self.shown():
            meta = info.get(app.filename)
            detail = SOURCE_LABELS.get(meta.source, "") + size_text(meta) if meta else ""
            if self.modified(app.id):
                detail += " · modified"
            actions = [c.RowAction("Modify", c.ignoring_text(self.select, app.id))]
            if meta is not None and meta.removable:
                label = "Really uninstall" if self.confirming == app.id else "Uninstall"
                actions.append(c.RowAction(label, c.ignoring_text(self.remove, app.id), destructive=True))
            icon = app.icon.to_string() if app.icon is not None else None
            rows.append(c.Row(app.name, detail.lstrip(" ·"), actions, app_icon=icon or FALLBACK_ICON))
        return rows

    def select(self, app_id: str) -> str:
        """Edit ``app_id`` in the Modify section."""
        self.selected = app_id
        return f"Modifying {self.props().name}: change it below"

    def remove(self, app_id: str) -> str:
        """Uninstall after a second press (pacman apps ask for the administrator password)."""
        app = next((a for a in self.apps() if a.id == app_id), None)
        meta = self.info().get(app.filename) if app else None
        if app is None or meta is None:
            msg = "that app is no longer installed"
            raise c.SettingError(msg)
        if self.confirming != app_id:
            self.confirming = app_id
            return f"Press Really uninstall to remove {app.name} ({meta.package})"
        self.confirming = ""
        try:
            self.uninstall(meta)
        except packages.UninstallError as err:
            raise c.SettingError(str(err)) from err
        self._read_at = -CATALOGUE_TTL_S
        return f"{app.name} was removed"

    # Modify ---------------------------------------------------------------------------------------------------

    def app_id(self) -> str:
        """The app being modified."""
        if not self.selected:
            msg = "press Modify on an app first"
            raise c.SettingError(msg)
        return self.selected

    def props(self) -> app_overrides.AppProperties:
        """The selected app's properties."""
        try:
            return self.overrides.read(self.app_id())
        except app_overrides.OverrideError as err:
            raise c.SettingError(str(err)) from err

    def change(self, update: Callable[[app_overrides.AppProperties], app_overrides.AppProperties]) -> None:
        """Save a change as the app's override."""
        try:
            self.overrides.write(self.app_id(), update(self.props()))
        except app_overrides.OverrideError as err:
            raise c.SettingError(str(err)) from err

    def reset(self) -> str:
        """Remove the override: the app's original properties come back."""
        try:
            self.overrides.reset(self.app_id())
        except app_overrides.OverrideError as err:
            raise c.SettingError(str(err)) from err
        return "Back to the original"

    def field(self, label: str, name: str, description: str = "", placeholder: str = "") -> c.Text:
        """A text field for one property."""
        return c.Text(
            label,
            lambda: str(getattr(self.props(), name)) if self.selected else "",
            lambda v: self.change(lambda p: app_overrides.with_value(p, name, v.strip())),
            placeholder=placeholder,
            description=description,
        )

    def list_field(self, label: str, name: str, separator: str, description: str = "") -> c.Text:
        """A text field for a list property."""

        def save(text: str) -> None:
            items = tuple(x.strip() for x in text.split(separator.strip() or None) if x.strip())
            self.change(lambda p: app_overrides.with_value(p, name, items))

        return c.Text(
            label,
            lambda: separator.join(getattr(self.props(), name)) if self.selected else "",
            save,
            description=description,
        )

    def switch(self, label: str, name: str, description: str = "") -> c.Toggle:
        """A switch for one property."""
        return c.Toggle(
            label,
            lambda: bool(self.selected) and bool(getattr(self.props(), name)),
            lambda v: self.change(lambda p: app_overrides.with_value(p, name, v)),
            description,
        )

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Apps",
                [
                    c.Text("Search apps", lambda: self.query, self._set_query, placeholder="Name or keyword"),
                    c.Rows("Installed apps", self.rows, "No app matches"),
                ],
            ),
            c.Section(
                "Modify",
                [
                    c.Info("App", lambda: self.props().name if self.selected else "Press Modify on an app"),
                    self.field("Name", "name"),
                    self.field("Icon", "icon", "An icon name or an image file"),
                    self.field("Command", "command", "Arguments included, e.g. firefox --private-window %u"),
                    self.switch("Hide from menus", "hidden"),
                    self.switch("Launch at login", "autostart"),
                    c.Action("Reset to original", self.reset, "Removes every change made here"),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "List",
                [
                    c.Choice("Sort by", lambda: list(SORTS.items()), lambda: self.sort, self._set_sort),
                    c.Choice("Show", lambda: list(FILTERS.items()), lambda: self.filter, self._set_filter),
                ],
            ),
            c.Section(
                "More properties",
                [
                    self.field("Working folder", "working_folder", placeholder="/srv/projects"),
                    self.list_field("Environment variables", "environment", " ", "NAME=value, separated by spaces"),
                    self.switch("Run in a terminal", "terminal"),
                    self.list_field("Categories", "categories", "; ", "Where menus file it, e.g. Development; Utility"),
                    self.list_field("Search keywords", "keywords", ", ", "Extra words the launcher finds it by"),
                ],
            ),
        ]

    def _set_query(self, text: str) -> None:
        self.query = text

    def _set_sort(self, value: str) -> None:
        self.sort = value

    def _set_filter(self, value: str) -> None:
        self.filter = value

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("installed-apps", "Installed apps", "view-app-grid-symbolic", self.basic, self.advanced)
