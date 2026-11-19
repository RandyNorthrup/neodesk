"""Settings, Notifications page: do not disturb, position; per-app mute, timeout, history."""

import dataclasses
from collections.abc import Callable

from neodesk import config
from neodesk.settings import controls as c
from neodesk.settings.backends import notifications as nt
from neodesk.settings.context import Desktop

POSITION_LABELS = {
    "top-right": "Top right",
    "top-center": "Top centre",
    "top-left": "Top left",
    "bottom-right": "Bottom right",
    "bottom-center": "Bottom centre",
    "bottom-left": "Bottom left",
}
TIMEOUTS = [3, 5, 6, 10, 20, 0]
HISTORY_SIZES = [5, 10, 20, 50]
HISTORY_SHOWN = 10


class NotificationsPage:
    """The page's settings and their backends."""

    def __init__(self, desktop: Desktop, mako: nt.Notifications) -> None:
        """Bind the page."""
        self.desktop, self.mako = desktop, mako

    def settings(self) -> config.NotificationsConfig:
        """NeoDesk's [notifications] settings."""
        return self.desktop.load().notifications

    def change(self, update: Callable[[config.NotificationsConfig], config.NotificationsConfig]) -> None:
        """Save a change and write it into mako's configuration."""
        changed = update(self.settings())
        for key, value in dataclasses.asdict(changed).items():
            if getattr(self.settings(), key) != value:
                self.desktop.set_config("notifications", key, tuple(value) if isinstance(value, list) else value)
        self.mako.apply(self.settings())

    def apps(self) -> list[str]:
        """Apps that sent notifications recently, then muted ones."""
        seen = list(dict.fromkeys(n.app for n in self.mako.history()))
        return [*seen, *(app for app in self.settings().muted if app not in seen)]

    def app_rows(self) -> list[c.Row]:
        """Each app with Mute or Allow."""
        muted = set(self.settings().muted)
        return [
            c.Row(
                app,
                "Muted" if app in muted else "Allowed",
                [c.RowAction("Allow" if app in muted else "Mute", c.ignoring_text(self.toggle_app, app))],
            )
            for app in self.apps()
        ]

    def toggle_app(self, app: str) -> str:
        """Mute or allow one app."""
        muted = list(self.settings().muted)
        now_muted = app not in muted
        updated = (*muted, app) if now_muted else tuple(a for a in muted if a != app)
        self.change(lambda s: dataclasses.replace(s, muted=updated))
        return f"{app} {'muted' if now_muted else 'allowed'}"

    def history_rows(self) -> list[c.Row]:
        """The most recent notifications."""
        return [
            c.Row(note.summary or "(no title)", note.app, (), "preferences-system-notifications-symbolic")
            for note in self.mako.history()[:HISTORY_SHOWN]
        ]

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Notifications",
                [
                    c.Toggle(
                        "Do not disturb",
                        self.mako.dnd,
                        self.mako.set_dnd,
                        "Notifications are kept in the history but not shown",
                    ),
                    c.Choice(
                        "Position",
                        lambda: list(POSITION_LABELS.items()),
                        self.mako.position,
                        lambda v: self.change(lambda s: dataclasses.replace(s, position=v)),
                    ),
                ],
            )
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section("Apps", [c.Rows("Apps", self.app_rows, "No app has sent a notification yet")]),
            c.Section(
                "Timing and history",
                [
                    c.Choice(
                        "Notifications go away after",
                        lambda: [(str(s), "Never" if s == 0 else f"{s} seconds") for s in TIMEOUTS],
                        lambda: str(self.mako.timeout_seconds()),
                        lambda v: self.change(lambda s: dataclasses.replace(s, timeout_seconds=int(v))),
                    ),
                    c.Choice(
                        "Keep in history",
                        lambda: [(str(n), f"{n} notifications") for n in HISTORY_SIZES],
                        lambda: str(self.mako.history_size()),
                        lambda v: self.change(lambda s: dataclasses.replace(s, history=int(v))),
                    ),
                    c.Rows("Recent", self.history_rows, "Nothing yet"),
                    c.Action("Show the last one again", self.mako.restore),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec(
            "notifications", "Notifications", "preferences-system-notifications-symbolic", self.basic, self.advanced
        )
