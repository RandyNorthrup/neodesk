"""Settings, Apps > Default apps: one row per role with Reset; every file type, searchable; Reset all."""

from neodesk.settings import controls as c
from neodesk.settings.backends import default_apps as da

TYPES_SHOWN = 25


class DefaultAppsPage:
    """The page's settings and their backend."""

    def __init__(self, backend: da.DefaultApps) -> None:
        """Bind the page."""
        self.da = backend
        self.query = ""

    def role(self, role: da.Role) -> c.Choice:
        """A dropdown of apps for one role."""

        def options() -> list[tuple[str, str]]:
            apps = self.da.role_apps(role)
            current = self.da.role_default(role)
            known = {app_id for app_id, _ in apps}
            return apps if current in known else [("", "None chosen"), *apps]

        return c.Choice(role.label, options, lambda: self.da.role_default(role), lambda v: self.da.set_role(role, v))

    def reset_rows(self) -> list[c.Row]:
        """Reset per role."""
        return [
            c.Row(
                role.label,
                da.app_name(self.da.role_default(role)) if self.da.role_default(role) else "System default",
                [c.RowAction("Reset", c.ignoring_text(self._reset_role, role))],
            )
            for role in (*da.ROLES, da.TERMINAL)
        ]

    def _reset_role(self, role: da.Role) -> str:
        self.da.reset_role(role)
        return f"{role.label}: back to the system default"

    def type_controls(self) -> list[c.Control]:
        """A choice per file type matching the search."""
        if len(self.query.strip()) < 2:  # noqa: PLR2004 - two letters narrow over a thousand types usefully
            return []
        return [self._type_choice(t) for t in self.da.file_types(self.query, TYPES_SHOWN)]

    def _type_choice(self, content_type: str) -> c.Choice:
        def options() -> list[tuple[str, str]]:
            apps = self.da.capable(content_type)
            return apps if self.da.default(content_type) in {i for i, _ in apps} else [("", "None"), *apps]

        return c.Choice(
            content_type,
            options,
            lambda: self.da.default(content_type),
            lambda v: self.da.reset(content_type) if not v else self.da.set_default(content_type, v),
        )

    def reset_all(self) -> str:
        """Back to the system defaults for every role and searched type."""
        types = [t for role in da.ROLES for t in role.types]
        count = self.da.reset_all([*types, *self.da.file_types(self.query, TYPES_SHOWN)] if self.query else types)
        return f"{count} file types back to the system defaults"

    def set_query(self, text: str) -> None:
        """Search file types."""
        self.query = text

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section("Default apps", [self.role(role) for role in (*da.ROLES, da.TERMINAL)]),
            c.Section("Reset", [c.Rows("Back to the system default", self.reset_rows)]),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "File types",
                [
                    c.Text(
                        "Search file types", lambda: self.query, self.set_query, placeholder="pdf, image/png, markdown…"
                    ),
                    c.Group("Matching file types", self.type_controls, "Type at least two letters to search"),
                    c.Action(
                        "Reset all", self.reset_all, "Every role and the file types found above", destructive=True
                    ),
                ],
            )
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec(
            "default-apps",
            "Default apps",
            "preferences-desktop-default-applications-symbolic",
            self.basic,
            self.advanced,
        )
