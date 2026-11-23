"""What Settings pages share: where files are, config access, and hooks to tell running surfaces about changes."""

from collections.abc import Callable
from dataclasses import dataclass, field

from neodesk import config, paths
from neodesk.settings.controls import SettingError


@dataclass
class Desktop:
    """The running desktop as Settings sees it."""

    dirs: paths.XdgDirs
    on_config_changed: list[Callable[[config.Config], None]] = field(default_factory=list)
    on_message: list[Callable[[str], None]] = field(default_factory=list)
    on_state_changed: list[Callable[[], None]] = field(default_factory=list)

    def notify(self, message: str) -> None:
        """Show ``message`` on the open Settings page (results of operations that finish later)."""
        for hook in self.on_message:
            hook(message)

    def changed(self) -> None:
        """System state changed (a network appeared, a device connected): re-read the open page."""
        for hook in self.on_state_changed:
            hook()

    def load(self) -> config.Config:
        """The current config (read fresh: another program may have changed it)."""
        try:
            return config.load(self.dirs.config_file)
        except config.ConfigError as err:
            raise SettingError(str(err)) from err

    def set_config(self, section: str, key: str, value: config.Value) -> None:
        """Change one config value, save it, and tell the running surfaces."""
        try:
            changed = config.with_value(self.load(), section, key, value)
        except config.ConfigError as err:
            raise SettingError(str(err)) from err
        try:
            config.write(changed, self.dirs.config_file)
        except OSError as err:  # shown on the page, as any other refusal
            msg = f"{self.dirs.config_file}: cannot write config: {err.strerror}"
            raise SettingError(msg) from err
        for hook in self.on_config_changed:
            hook(changed)

    def getter(self, section: str, key: str) -> Callable[[], config.Value]:
        """A function returning the current value of section.key."""
        return lambda: getattr(getattr(self.load(), section), key)

    def setter(self, section: str, key: str) -> Callable[[config.Value], None]:
        """A function saving a new value of section.key."""
        return lambda value: self.set_config(section, key, value)
