"""Settings, Wallpaper page: image or colour and fit; per-monitor images, slideshow, lock and login images."""

import shutil
import subprocess
from pathlib import Path

from neodesk import config, paths
from neodesk.settings import controls as c
from neodesk.settings.backends import wallpaper as wp
from neodesk.settings.context import Desktop
from neodesk.theme import apply, literals, model

HELPER = "/usr/lib/neodesk/neodesk-helper"
PKEXEC = "/usr/bin/pkexec"
HELPER_TIMEOUT_S = 120
FITS = [("fill", "Fill the screen"), ("fit", "Fit inside"), ("centre", "Centre"), ("stretch", "Stretch")]


class Wallpaper:
    """The page's settings and their backends."""

    def __init__(self, desktop: Desktop) -> None:
        """Bind the page."""
        self.desktop = desktop

    @property
    def home(self) -> Path:
        """The user's home folder."""
        return self.desktop.dirs.home

    def settings(self) -> config.WallpaperConfig:
        """The [wallpaper] settings."""
        return self.desktop.load().wallpaper

    def set_image(self, value: str) -> None:
        """Show ``value`` on every monitor."""
        wp.check_image(value, self.home)
        self.desktop.set_config("wallpaper", "image", value.strip())
        self.desktop.set_config("wallpaper", "mode", "image")

    def set_colour(self, value: str) -> None:
        """Background colour."""
        self.desktop.set_config("wallpaper", "colour", wp.check_colour(value))

    def add_monitor_image(self, entry: str) -> None:
        """Add OUTPUT=path."""
        output, _, value = entry.partition("=")
        if not output.strip() or not value.strip():
            msg = "write it as OUTPUT=path, e.g. HDMI-A-1=~/Pictures/wide.png"
            raise c.SettingError(msg)
        wp.check_image(value.strip(), self.home)
        others = [e for e in self.settings().per_monitor if e.partition("=")[0] != output.strip()]
        self.desktop.set_config("wallpaper", "per_monitor", (*others, f"{output.strip()}={value.strip()}"))

    def set_slideshow(self, folder: str) -> None:
        """Cycle through the images of ``folder`` ('' turns the slideshow off)."""
        if folder.strip() and not wp.slideshow(folder.strip(), self.home):
            msg = f"{folder} has no PNG, JPEG or WebP images"
            raise c.SettingError(msg)
        self.desktop.set_config("wallpaper", "slideshow_folder", folder.strip())

    # Lock screen ----------------------------------------------------------------------------------------------

    def _hyprlock_files(self) -> tuple[Path, Path]:
        dirs = self.desktop.dirs
        return dirs.config_home / paths.APP_NAME / "templates" / "hyprlock", dirs.config_home / "hypr" / "hyprlock.conf"

    def lock_image(self) -> str:
        """The lock screen's image."""
        template, conf = self._hyprlock_files()
        source = template if template.exists() else conf
        return wp.lock_image(source.read_text(encoding="utf-8")) if source.exists() else ""

    def set_lock_image(self, value: str) -> None:
        """Show ``value`` behind the lock screen."""
        image = wp.check_image(value, self.home)
        template, conf = self._hyprlock_files()
        if template.exists():  # NeoDesk themes hyprlock: change its template, then render it
            template.write_text(wp.with_lock_image(template.read_text(encoding="utf-8"), image), encoding="utf-8")
            theme = model.builtin(self.desktop.load().appearance.theme)
            conf.write_text(literals.render_template(template.read_text(encoding="utf-8"), theme), encoding="utf-8")
            return
        if not conf.exists():
            msg = f"{conf} does not exist (is hyprlock installed and set up?)"
            raise c.SettingError(msg)
        backup = conf.with_name(conf.name + apply.BACKUP_SUFFIX)
        if not backup.exists():
            shutil.copy2(conf, backup)
        conf.write_text(wp.with_lock_image(conf.read_text(encoding="utf-8"), image), encoding="utf-8")

    def set_login_image(self, value: str) -> str:
        """Copy ``value`` into the login screen theme (asks for the administrator password)."""
        image = wp.check_image(value, self.home)
        proc = subprocess.run(  # noqa: S603 - fixed helper; the path is one argument the helper validates
            [PKEXEC, HELPER, "sddm-background", str(image)],
            capture_output=True,
            text=True,
            timeout=HELPER_TIMEOUT_S,
            check=False,
        )
        if proc.returncode != 0:
            msg = f"the login background was not changed: {proc.stderr.strip() or 'authorisation refused'}"
            raise c.SettingError(msg)
        return "The login screen shows the new image from the next login"

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Desktop",
                [
                    c.Choice(
                        "Show",
                        lambda: [("image", "An image"), ("colour", "A colour")],
                        lambda: self.settings().mode,
                        self.desktop.setter("wallpaper", "mode"),
                    ),
                    c.Text(
                        "Image", lambda: self.settings().image, self.set_image, placeholder="~/Pictures/wallpaper.png"
                    ),
                    c.Text("Colour", lambda: self.settings().colour, self.set_colour, placeholder="#0d0809"),
                    c.Choice("Fit", lambda: FITS, lambda: self.settings().fit, self.desktop.setter("wallpaper", "fit")),
                ],
            )
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "Monitors",
                [
                    c.Items(
                        "Per-monitor images",
                        lambda: self.settings().per_monitor,
                        lambda v: self.desktop.set_config("wallpaper", "per_monitor", tuple(v)),
                    ),
                    c.Text(
                        "Add a monitor image",
                        lambda: "",
                        self.add_monitor_image,
                        placeholder="HDMI-A-1=~/Pictures/wide.png",
                    ),
                ],
            ),
            c.Section(
                "Slideshow",
                [
                    c.Text(
                        "Slideshow folder",
                        lambda: self.settings().slideshow_folder,
                        self.set_slideshow,
                        placeholder="~/Pictures/Wallpapers",
                        description="Empty turns the slideshow off",
                    ),
                    c.Slider(
                        "Change every",
                        1,
                        240,
                        1,
                        lambda: self.settings().slideshow_minutes,
                        lambda v: self.desktop.set_config("wallpaper", "slideshow_minutes", int(v)),
                        unit=" min",
                    ),
                ],
            ),
            c.Section(
                "Lock and login",
                [
                    c.Text(
                        "Lock screen image", self.lock_image, self.set_lock_image, placeholder="~/Pictures/lock.png"
                    ),
                    c.Action(
                        "Use the lock screen image at login",
                        lambda: self.set_login_image(self.lock_image()),
                        "Copies it into the login screen theme; asks for the administrator password",
                    ),
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("wallpaper", "Wallpaper", "preferences-desktop-wallpaper-symbolic", self.basic, self.advanced)
