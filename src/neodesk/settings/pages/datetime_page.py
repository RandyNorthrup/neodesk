"""Settings, Date & time page: time zone, automatic time, 12/24-hour clock; time servers, manual time, formats."""

from datetime import datetime

from neodesk.settings import controls as c
from neodesk.settings.backends import datetime_backend as dtb

MANUAL_FORMAT = "%Y-%m-%d %H:%M"


class DateTimePage:
    """The page's settings and their backend."""

    def __init__(self, backend: dtb.DateTime) -> None:
        """Bind the page."""
        self.dt = backend

    def now_text(self) -> str:
        """The current local time, as typed into the manual field."""
        return datetime.now().astimezone().strftime(MANUAL_FORMAT)

    def set_manual(self, text: str) -> None:
        """Set the clock from ``YYYY-MM-DD HH:MM`` (local time)."""
        try:
            when = datetime.strptime(text.strip(), MANUAL_FORMAT).astimezone()
        except ValueError as err:
            msg = "type the date and time as 2026-12-31 21:30"
            raise c.SettingError(msg) from err
        self.dt.set_time(when)

    def locale_options(self) -> list[tuple[str, str]]:
        """Installed locales with an example date and the first day of their week."""
        options = []
        for name in dtb.installed_locales():
            facts = dtb.locale_facts(name)
            if facts is not None:
                options.append((name, f"{facts[0]} · weeks start on {facts[1]} ({name})"))
        current = self.dt.time_locale()
        known = {value for value, _ in options}
        return options if current in known else [(current, f"{current} (not installed)"), *options]

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Date and time",
                [
                    c.Choice(
                        "Time zone",
                        lambda: [(z, z.replace("_", " ")) for z in self.dt.timezones()],
                        self.dt.timezone,
                        self.dt.set_timezone,
                        "Changing it may ask for the administrator password",
                    ),
                    c.Toggle(
                        "Set the time automatically",
                        self.dt.automatic,
                        self.dt.set_automatic,
                        "From time servers on the internet",
                    ),
                    c.Choice(
                        "Clock",
                        lambda: [("24h", "24-hour (21:30)"), ("12h", "12-hour (9:30 PM)")],
                        self.dt.clock_format,
                        self.dt.set_clock_format,
                        "In apps that follow the desktop setting",
                    ),
                ],
            )
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "Time",
                [
                    c.Text(
                        "Time servers",
                        self.dt.time_servers,
                        self.dt.set_time_servers,
                        placeholder="0.pool.ntp.org 1.pool.ntp.org",
                        description="Separated by spaces; empty uses your distribution's servers",
                    ),
                    c.Text(
                        "Date and time",
                        self.now_text,
                        self.set_manual,
                        placeholder="2026-12-31 21:30",
                        description="Only when automatic time is off",
                    ),
                ],
            ),
            c.Section(
                "Formats",
                [
                    c.Choice(
                        "Date format and first day of the week",
                        self.locale_options,
                        self.dt.time_locale,
                        self.dt.set_time_locale,
                        "For programs started from now on; generate more with locale-gen",
                    ),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("datetime", "Date & time", "preferences-system-time-symbolic", self.basic, self.advanced)
