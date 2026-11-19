"""Settings, Lock & login page: lock after idle, lock on sleep, fingerprints; login theme and images, lockout."""

import dataclasses
import threading
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from neodesk.helper import client
from neodesk.helper import main as helper
from neodesk.settings import controls as c
from neodesk.settings.backends import fingerprint as fp
from neodesk.settings.backends import idle as idl
from neodesk.settings.context import Desktop
from neodesk.settings.pages import power as power_page
from neodesk.settings.pages.wallpaper_page import Wallpaper
from neodesk.theme import apply, model

FOLLOW = "follow"
ATTEMPTS = [0, 3, 5, 10]
LOCKOUT_SECONDS = [60, 300, 600, 1800, 0]
FAILLOCK_DEFAULTS = {"deny": 3, "unlock_time": 600}  # pam_faillock's own defaults
SECONDS_PER_MINUTE = 60

type ApplyLogin = Callable[[model.Theme], None]


@dataclass(frozen=True)
class SystemFiles:
    """System files the page reads (tests point them at a temporary tree)."""

    faillock_conf: Path = Path("/etc/security/faillock.conf")
    sddm_themes: Path = Path("/usr/share/sddm/themes")


@dataclass(frozen=True)
class Sources:
    """Where the page's settings live."""

    desktop: Desktop
    idle: idl.Idle
    prints: fp.Fingerprints
    wallpaper: Wallpaper  # supplies the lock and login image controls
    apply_login: ApplyLogin  # themes the login screen
    files: SystemFiles = SystemFiles()


def faillock_values(conf: Path) -> tuple[int, int]:
    """(failed attempts before lockout, lockout seconds) from faillock.conf."""
    values = dict(FAILLOCK_DEFAULTS)
    try:
        lines = conf.read_text(encoding="utf-8").splitlines()
    except OSError:
        lines = []
    for line in lines:
        key, sep, value = line.partition("=")
        if sep and not line.lstrip().startswith("#") and key.strip() in values and value.strip().isdigit():
            values[key.strip()] = int(value.strip())
    return values["deny"], values["unlock_time"]


def has_user_list(themes: Path) -> bool:
    """Whether the active login theme shows a list of users (its QML draws one from SDDM's user model)."""
    try:
        main = helper.active_sddm_theme(helper.Environment(sddm_themes=themes)) / helper.QML
        return "model: userModel" in main.read_text(encoding="utf-8")
    except helper.Refused, OSError:
        return False


def lockout_label(seconds: int) -> str:
    """How long a locked account stays locked."""
    if seconds == 0:
        return "Until an administrator unlocks it"
    minutes = seconds // SECONDS_PER_MINUTE
    return f"{minutes} minute{'' if minutes == 1 else 's'}"


def attempts_label(count: int) -> str:
    """How many wrong passwords lock the account."""
    return "Never" if count == 0 else f"{count} wrong passwords"


def apply_login_in_background(desktop: Desktop) -> ApplyLogin:
    """Theme only the login screen, off the main loop (the administrator prompt waits for the user)."""

    def run(theme: model.Theme) -> None:
        def work() -> None:
            ctx = apply.Context(desktop.dirs, state=apply.load_state(desktop.dirs))
            report = apply.apply_theme(theme, ["sddm"], ctx, model.builtin(desktop.load().appearance.theme))
            for problem in report.failed.values():
                desktop.notify(problem)

        threading.Thread(target=work, daemon=True).start()

    return run


class LockPage:
    """The page's settings and their backends."""

    def __init__(self, sources: Sources) -> None:
        """Bind the page."""
        self.s = sources
        self.enrolling = False

    # Fingerprints ---------------------------------------------------------------------------------------------

    def finger_rows(self) -> list[c.Row]:
        """Saved fingers with Remove."""
        return [
            c.Row(
                fp.finger_name(finger),
                "",
                [c.RowAction("Remove", c.ignoring_text(self.s.prints.remove, finger), destructive=True)],
                "auth-fingerprint-symbolic",
            )
            for finger in self.s.prints.enrolled()
        ]

    def enroll(self) -> str:
        """Save another finger (or stop); progress and the result arrive as page messages."""
        if self.enrolling:
            self.s.prints.cancel_enroll()
            self.enrolling = False
            return "Stopped adding a fingerprint"
        finger = self.s.prints.next_finger()

        def done(saved: bool, message: str) -> None:  # noqa: FBT001 - the outcome
            self.enrolling = False
            self.s.desktop.notify(message)
            if saved:
                self.s.desktop.changed()

        self.s.prints.enroll(finger, self.s.desktop.notify, done)
        self.enrolling = True
        return f"Touch the sensor with your {fp.finger_name(finger).lower()}"

    # Login screen ---------------------------------------------------------------------------------------------

    def login_theme(self) -> str:
        """FOLLOW, or the theme the login screen keeps when the desktop theme changes."""
        if "sddm" in self.s.desktop.load().appearance.themed_surfaces:
            return FOLLOW
        current = apply.load_state(self.s.desktop.dirs).get("sddm", {}).get("current")
        return str(current) if current else FOLLOW

    def set_login_theme(self, key: str) -> None:
        """Follow the desktop theme, or keep one theme at login."""
        appearance = self.s.desktop.load().appearance
        surfaces = [name for name in appearance.themed_surfaces if name != "sddm"]
        if key == FOLLOW:
            surfaces.append("sddm")
        theme = model.builtin(appearance.theme if key == FOLLOW else key)
        self.s.desktop.set_config("appearance", "themed_surfaces", tuple(surfaces))
        self.s.apply_login(theme)

    def lockout(self) -> tuple[int, int]:
        """(wrong passwords before lockout, seconds locked)."""
        return faillock_values(self.s.files.faillock_conf)

    def set_lockout(self, deny: int | None = None, unlock: int | None = None) -> None:
        """Failed-password lockout (asks for the administrator password)."""
        current_deny, current_unlock = self.lockout()
        values = [str(current_deny if deny is None else deny), str(current_unlock if unlock is None else unlock)]
        try:
            client.ask(["faillock", *values], "the lockout was not changed")
        except client.HelperError as err:
            raise c.SettingError(str(err)) from err

    def set_idle(self, change: Callable[[idl.IdleSettings], idl.IdleSettings]) -> None:
        """Change the idle settings (shared with the Power page)."""
        self.s.idle.write(change(self.s.idle.read()))

    def user_list(self) -> str:
        """Whether the login screen lists users (decided by its theme)."""
        if has_user_list(self.s.files.sddm_themes):
            return "Shown by this login theme"
        return "This login theme asks for a name instead of listing users"

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Locking",
                [
                    c.Choice(
                        "Lock the screen after",
                        power_page.minute_options,
                        lambda: str(self.s.idle.read().lock_minutes),
                        lambda v: self.set_idle(lambda s: dataclasses.replace(s, lock_minutes=int(v))),
                    ),
                    c.Toggle(
                        "Lock when going to sleep",
                        lambda: self.s.idle.read().lock_on_suspend,
                        lambda v: self.set_idle(lambda s: dataclasses.replace(s, lock_on_suspend=v)),
                    ),
                ],
            ),
            c.Section(
                "Fingerprints",
                [
                    c.Rows("Saved fingerprints", self.finger_rows, "No fingerprints saved"),
                    c.Action("Add a fingerprint", self.enroll, "Press again to stop"),
                ],
            ),
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "Login screen",
                [
                    c.Choice(
                        "Login screen theme",
                        lambda: [(FOLLOW, "Same as the desktop"), *((t.key, t.name) for t in model.all_builtin())],
                        self.login_theme,
                        self.set_login_theme,
                        "Changing it asks for the administrator password",
                    ),
                    c.Info("User list", self.user_list),
                ],
            ),
            self.s.wallpaper.lock_and_login(),
            c.Section(
                "Wrong passwords",
                [
                    c.Choice(
                        "Lock the account after",
                        lambda: [(str(n), attempts_label(n)) for n in ATTEMPTS],
                        lambda: str(self.lockout()[0]),
                        lambda v: self.set_lockout(deny=int(v)),
                        "Asks for the administrator password",
                    ),
                    c.Choice(
                        "Locked for",
                        lambda: [(str(s), lockout_label(s)) for s in LOCKOUT_SECONDS],
                        lambda: str(self.lockout()[1]),
                        lambda v: self.set_lockout(unlock=int(v)),
                    ),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("lock", "Lock & login", "system-lock-screen-symbolic", self.basic, self.advanced)
