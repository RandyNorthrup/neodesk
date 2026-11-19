"""Settings, Power page: battery, power mode, keep awake, lid, idle timers; buttons, low battery, charge limit."""

import dataclasses
from collections.abc import Callable

from neodesk.settings import controls as c
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import power as pwr

MINUTES = [0, 1, 2, 5, 10, 15, 30, 60, 120]
PROFILE_LABELS = {"power-saver": "Power saver", "balanced": "Balanced", "performance": "Performance"}
ACTION_LABELS = {
    "suspend": "Sleep",
    "lock": "Lock the screen",
    "hibernate": "Hibernate",
    "suspend-then-hibernate": "Sleep, then hibernate",
    "poweroff": "Shut down",
    "ignore": "Do nothing",
}
CRITICAL_LABELS = {"HybridSleep": "Hybrid sleep", "Hibernate": "Hibernate", "PowerOff": "Shut down"}
CHARGE_STEP = 5


def minute_options() -> list[tuple[str, str]]:
    """Idle times as choices."""
    return [(str(m), "Never" if m == 0 else f"{m} minute{'s' if m > 1 else ''}") for m in MINUTES]


def with_current(labels: dict[str, str], current: str) -> list[tuple[str, str]]:
    """The known choices, plus the current value when it is something else (set outside NeoDesk)."""
    options = list(labels.items())
    return options if current in labels or not current else [(current, f"{current} (set elsewhere)"), *options]


class PowerPage:
    """The page's settings and their backends."""

    def __init__(self, power: pwr.Power, idle: idl.Idle) -> None:
        """Bind the page."""
        self.power, self.idle = power, idle

    def battery_text(self) -> str:
        """Charge, state and time left."""
        battery = self.power.battery()
        if battery is None:
            return "No battery"
        left = f" · {battery.minutes_left // 60} h {battery.minutes_left % 60} min left" if battery.minutes_left else ""
        return f"{battery.percent:g} % · {battery.state}{left}"

    def health_text(self) -> str:
        """Capacity now compared with new."""
        battery = self.power.battery()
        if battery is None or battery.health is None:
            return "Not reported"
        return f"{battery.health:g} % of its original capacity"

    def set_idle(self, change: Callable[[idl.IdleSettings], idl.IdleSettings]) -> None:
        """Change the idle settings."""
        self.idle.write(change(self.idle.read()))

    def button(self, label: str, key: str, description: str = "") -> c.Choice:
        """A choice for what a logind key does."""
        return c.Choice(
            label,
            lambda: with_current(ACTION_LABELS, self.power.button(key)),
            lambda: self.power.button(key),
            lambda v: self.power.set_button(key, v),
            description,
        )

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Battery",
                [
                    c.Info("Battery", self.battery_text),
                    c.Info("Battery health", self.health_text),
                ],
            ),
            c.Section(
                "Power mode",
                [
                    c.Choice(
                        "Power mode",
                        lambda: [(p, PROFILE_LABELS.get(p, p)) for p in self.power.profiles()],
                        self.power.profile,
                        self.power.set_profile,
                        "Power saver gives longer battery life",
                    ),
                    c.Toggle(
                        "Keep awake",
                        self.power.keeping_awake,
                        self.power.keep_awake,
                        "The screen stays on and the computer does not sleep or lock while this is on",
                    ),
                ],
            ),
            c.Section(
                "When idle",
                [
                    c.Choice(
                        "Turn the screen off after",
                        minute_options,
                        lambda: str(self.idle.read().screen_off_minutes),
                        lambda v: self.set_idle(lambda s: dataclasses.replace(s, screen_off_minutes=int(v))),
                    ),
                    c.Choice(
                        "Sleep after",
                        minute_options,
                        lambda: str(self.idle.read().sleep_minutes),
                        lambda v: self.set_idle(lambda s: dataclasses.replace(s, sleep_minutes=int(v))),
                    ),
                ],
            ),
            c.Section(
                "Lid",
                [
                    self.button(
                        "When the lid is closed", "HandleLidSwitch", "Changing this asks for the administrator password"
                    ),
                    self.button("When the lid is closed on mains power", "HandleLidSwitchExternalPower"),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        charge: list[c.Control] = (
            [
                c.Slider(
                    "Stop charging at",
                    50,
                    100,
                    CHARGE_STEP,
                    lambda: self.power.charge_limit() or 100,
                    lambda v: self.power.set_charge_limit(int(v)),
                    unit=" %",
                    description="A lower limit makes the battery last more years",
                )
            ]
            if self.power.charge_limit() is not None
            else [c.Info("Battery charge limit", lambda: "This battery cannot limit charging")]
        )
        return [
            c.Section(
                "Buttons",
                [
                    self.button("Power button", "HandlePowerKey"),
                    self.button("Sleep key", "HandleSuspendKey"),
                ],
            ),
            c.Section(
                "Locking",
                [
                    c.Choice(
                        "Lock the screen after",
                        minute_options,
                        lambda: str(self.idle.read().lock_minutes),
                        lambda v: self.set_idle(lambda s: dataclasses.replace(s, lock_minutes=int(v))),
                        "Also on the Lock & login page",
                    ),
                ],
            ),
            c.Section(
                "Battery",
                [
                    c.Choice(
                        "When the battery is almost empty",
                        lambda: with_current(CRITICAL_LABELS, self.power.critical_action()),
                        self.power.critical_action,
                        self.power.set_critical_action,
                    ),
                    *charge,
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("power", "Power", "battery-good-symbolic", self.basic, self.advanced)
