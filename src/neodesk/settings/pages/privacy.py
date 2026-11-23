"""Settings, Search & privacy page: what the launcher sends and reads; indexed folders and history."""

from pathlib import Path

from neodesk import config, ipc, paths
from neodesk.launcher import ranking, sources_web
from neodesk.settings import controls as c
from neodesk.settings.context import Desktop


class Privacy:
    """The page's settings and their backends."""

    def __init__(self, desktop: Desktop) -> None:
        """Bind the page to the config and the indexer."""
        self.desktop = desktop

    def search(self) -> config.SearchConfig:
        """The [search] settings."""
        return self.desktop.load().search

    def add_folder(self, key: str, text: str) -> None:
        """Add a folder (absolute or ~/…) to indexed_folders or excluded_folders."""
        value = text.strip()
        if not value:
            return
        try:
            path = config.expand_home(value, self.desktop.dirs.home) if value.startswith(("~", "/")) else None
        except config.ConfigError:  # ~name: another user's home is not written this way
            path = None
        if path is None or not path.is_dir():
            msg = f"{value} is not a folder"
            raise c.SettingError(msg)
        current = getattr(self.search(), key)
        if value not in current:
            self.desktop.set_config("search", key, (*current, value))

    def clear_usage(self) -> str:
        """Forget which results were opened and when."""
        try:
            Path(self.desktop.dirs.state_dir / ranking.USAGE_FILE).unlink(missing_ok=True)
        except OSError as err:
            raise c.SettingError(str(err)) from err
        return "Usage history cleared"

    def rebuild(self) -> str:
        """Ask the indexer to rescan everything."""
        try:
            socket = self.desktop.dirs.socket("indexer")
        except paths.RuntimeDirMissingError as err:
            raise c.SettingError(str(err)) from err
        try:
            ipc.call(socket, ipc.Request("rebuild"))
        except OSError as err:
            msg = "the file index is not running (systemctl --user start neodesk-indexer)"
            raise c.SettingError(msg) from err
        except (ipc.RemoteError, ipc.ProtocolError) as err:
            msg = f"the file index was not rebuilt: {err}"
            raise c.SettingError(msg) from err
        return "The file index is being rebuilt"

    def set_browsers(self, names: object) -> None:
        """Browsers whose history is read."""
        self.desktop.set_config("search", "browsers", tuple(names))  # type: ignore[arg-type]

    def basic(self) -> list[c.Section]:
        """Basic settings."""
        return [
            c.Section(
                "Launcher",
                [
                    c.Toggle(
                        "Web suggestions",
                        lambda: self.search().web_suggestions,
                        self.desktop.setter("search", "web_suggestions"),
                        "While on, what you type in the launcher is sent to Google to suggest searches",
                    ),
                    c.Toggle(
                        "Websites from browser history",
                        lambda: self.search().browser_history,
                        self.desktop.setter("search", "browser_history"),
                        "Read locally, only while the launcher is open",
                    ),
                ],
            )
        ]

    def advanced(self) -> list[c.Section]:
        """Advanced settings."""
        return [
            c.Section(
                "File index",
                [
                    c.Items(
                        "Indexed folders",
                        lambda: self.search().indexed_folders,
                        lambda v: self.desktop.set_config("search", "indexed_folders", tuple(v)),
                    ),
                    c.Text(
                        "Add an indexed folder",
                        lambda: "",
                        lambda v: self.add_folder("indexed_folders", v),
                        placeholder="~/Projects",
                    ),
                    c.Items(
                        "Left out",
                        lambda: self.search().excluded_folders,
                        lambda v: self.desktop.set_config("search", "excluded_folders", tuple(v)),
                    ),
                    c.Text(
                        "Leave a folder out",
                        lambda: "",
                        lambda v: self.add_folder("excluded_folders", v),
                        placeholder="~/Private",
                    ),
                    c.Action("Rebuild the index", self.rebuild),
                ],
            ),
            c.Section(
                "Browsers",
                [
                    c.Items(
                        "Browsers read",
                        lambda: self.search().browsers,
                        self.set_browsers,
                        describe=lambda b: sources_web.BROWSERS[b][0],
                    ),
                    c.Choice(
                        "Read another browser",
                        lambda: [
                            ("", "—"),
                            *[
                                (b, sources_web.BROWSERS[b][0])
                                for b in config.BROWSERS
                                if b not in self.search().browsers
                            ],
                        ],
                        lambda: "",
                        lambda b: self.set_browsers((*self.search().browsers, b)) if b else None,
                    ),
                ],
            ),
            c.Section(
                "History",
                [
                    c.Action(
                        "Clear usage history",
                        self.clear_usage,
                        "Results you opened often stop ranking higher",
                        destructive=True,
                    )
                ],
            ),
        ]

    def spec(self) -> c.PageSpec:
        """The page."""
        return c.PageSpec("privacy", "Search & privacy", "system-search-symbolic", self.basic, self.advanced)
