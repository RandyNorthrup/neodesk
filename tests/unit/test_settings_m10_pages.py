"""AC-APPS-1/2/3, AC-DEF-1/2 (pages): search, filter, two-step uninstall, Modify fields, default-app rows."""

from pathlib import Path
from typing import Any

import pytest

from neodesk import app_overrides, paths
from neodesk.desktop_entries import App
from neodesk.settings import controls as c
from neodesk.settings.backends import default_apps as da
from neodesk.settings.backends import packages
from neodesk.settings.pages import default_apps as default_apps_page
from neodesk.settings.pages import installed_apps

VIEWER = "[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer %f\nKeywords=photo;\nCategories=Graphics;\n"


def controls(sections: list[c.Section]) -> dict[str, Any]:
    return {control.label: control for s in sections for control in s.controls}


def app(app_id: str, name: str, filename: str, keywords: tuple[str, ...] = ()) -> App:
    return App(app_id, name, "", "", keywords, "x", (), filename, None)


@pytest.fixture
def page(xdg_env: paths.XdgDirs, tmp_path: Path) -> tuple[installed_apps.InstalledAppsPage, list[str]]:
    system = tmp_path / "system"
    (system / "applications").mkdir(parents=True)
    (system / "applications" / "viewer.desktop").write_text(VIEWER, encoding="utf-8")
    (system / "applications" / "tool.desktop").write_text(VIEWER.replace("Viewer", "Tool"), encoding="utf-8")
    apps = [
        app("viewer.desktop", "Viewer", "/v", ("photo",)),
        app("tool.desktop", "Tool", "/t"),
        app("big.desktop", "Big Game", "/b"),
    ]
    infos = {
        "/v": packages.PackageInfo(packages.Source.REPOSITORY, "viewer", 2_000_000, system=False),
        "/t": packages.PackageInfo(packages.Source.REPOSITORY, "coreutils", 1_000, system=True),
        "/b": packages.PackageInfo(packages.Source.FLATPAK, "com.big.Game", 900_000_000, system=False),
    }
    removed: list[str] = []

    def uninstall(info: packages.PackageInfo) -> None:
        if info.package == "com.big.Game":
            msg = "com.big.Game was not removed: busy"
            raise packages.UninstallError(msg)
        removed.append(str(info.package))

    store = app_overrides.Overrides(xdg_env, [system])
    return installed_apps.InstalledAppsPage(store, lambda: apps, lambda _files: infos, uninstall), removed


def test_search_sort_and_filter(page: tuple[installed_apps.InstalledAppsPage, list[str]]) -> None:
    view, _ = page
    found = controls([*view.basic(), *view.advanced()])
    assert [r.title for r in found["Installed apps"].rows()] == ["Viewer", "Tool", "Big Game"]
    found["Search apps"].set("photo")
    assert [r.title for r in found["Installed apps"].rows()] == ["Viewer"]
    found["Search apps"].set("")
    found["Sort by"].set("size")
    rows = found["Installed apps"].rows()
    assert [r.title for r in rows] == ["Big Game", "Viewer", "Tool"]
    assert rows[0].detail == "Flatpak · 900 MB"
    assert [a.label for a in rows[2].actions] == ["Modify"]  # a system package is never offered for removal
    found["Show"].set("removable")
    assert [r.title for r in found["Installed apps"].rows()] == ["Big Game", "Viewer"]
    found["Show"].set("flatpak")
    assert [r.title for r in found["Installed apps"].rows()] == ["Big Game"]
    found["Sort by"].set("source")
    found["Show"].set("all")
    assert [r.title for r in found["Installed apps"].rows()] == ["Tool", "Viewer", "Big Game"]  # repositories first


def test_uninstall_asks_twice(page: tuple[installed_apps.InstalledAppsPage, list[str]]) -> None:
    view, removed = page
    assert view.remove("viewer.desktop") == "Press Really uninstall to remove Viewer (viewer)"
    assert next(r for r in view.rows() if r.title == "Viewer").actions[1].label == "Really uninstall"
    assert removed == []
    assert view.remove("viewer.desktop") == "Viewer was removed"
    assert removed == ["viewer"]
    view.remove("big.desktop")
    with pytest.raises(c.SettingError, match="busy"):
        view.remove("big.desktop")
    with pytest.raises(c.SettingError, match="no longer installed"):
        view.remove("gone.desktop")


def test_modify_and_reset(page: tuple[installed_apps.InstalledAppsPage, list[str]]) -> None:
    view, _ = page
    found = controls([*view.basic(), *view.advanced()])
    assert found["App"].get() == "Press Modify on an app"
    assert found["Name"].get() == ""
    with pytest.raises(c.SettingError, match="press Modify"):
        found["Name"].set("x")
    row = next(r for r in view.rows() if r.title == "Viewer")
    assert row.actions[0].run("") == "Modifying Viewer: change it below"
    found["Name"].set("  Photos ")
    found["Command"].set("viewer --new %f")
    found["Hide from menus"].set(True)
    found["Environment variables"].set("A=1  B=two")
    found["Categories"].set("Graphics; Viewer")
    found["Search keywords"].set("photo, picture")
    found["Run in a terminal"].set(True)
    props = view.props()
    assert (props.name, props.command, props.hidden, props.environment) == (
        "Photos",
        "viewer --new %f",
        True,
        ("A=1", "B=two"),
    )
    assert (props.categories, props.keywords, props.terminal) == (("Graphics", "Viewer"), ("photo", "picture"), True)
    assert found["Categories"].get() == "Graphics; Viewer"
    assert "modified" in next(r for r in view.rows() if r.title == "Viewer").detail
    with pytest.raises(c.SettingError, match="not a folder"):
        found["Working folder"].set("/does/not/exist")
    assert found["Reset to original"].run() == "Back to the original"
    assert view.props().name == "Viewer"


class FakeDefaults:
    def __init__(self) -> None:
        self.calls: list[tuple[str, ...]] = []

    def role_apps(self, _role: da.Role) -> list[tuple[str, str]]:
        return [("a.desktop", "App A"), ("b.desktop", "App B")]

    def role_default(self, role: da.Role) -> str:
        return "a.desktop" if role.key == "web" else ""

    def set_role(self, role: da.Role, app_id: str) -> None:
        self.calls.append(("role", role.key, app_id))

    def reset_role(self, role: da.Role) -> None:
        self.calls.append(("reset", role.key))

    def file_types(self, query: str, _limit: int) -> list[str]:
        return ["application/pdf"] if "pdf" in query else []

    def capable(self, _content_type: str) -> list[tuple[str, str]]:
        return [("a.desktop", "App A")]

    def default(self, _content_type: str) -> str:
        return ""

    def set_default(self, content_type: str, app_id: str) -> None:
        self.calls.append(("type", content_type, app_id))

    def reset(self, content_type: str) -> None:
        self.calls.append(("reset-type", content_type))

    def reset_all(self, content_types: list[str]) -> int:
        return len(content_types)


def test_default_apps_page(monkeypatch: pytest.MonkeyPatch) -> None:
    backend = FakeDefaults()
    monkeypatch.setattr(da, "app_name", lambda app_id: app_id.upper())
    view = default_apps_page.DefaultAppsPage(backend)  # type: ignore[arg-type]
    found = controls([*view.basic(), *view.advanced()])
    assert found["Web browser"].options() == [("a.desktop", "App A"), ("b.desktop", "App B")]
    assert found["Mail"].options()[0] == ("", "None chosen")
    found["Mail"].set("b.desktop")
    rows = {r.title: r for r in found["Back to the system default"].rows()}
    assert rows["Web browser"].detail == "A.DESKTOP"
    assert rows["Terminal"].detail == "System default"
    rows["Terminal"].actions[0].run("")
    assert found["Matching file types"].controls() == []
    found["Search file types"].set("pdf")
    pdf = found["Matching file types"].controls()[0]
    assert (pdf.label, pdf.options()) == ("application/pdf", [("", "None"), ("a.desktop", "App A")])
    pdf.set("a.desktop")
    pdf.set("")
    assert found["Reset all"].run().endswith("file types back to the system defaults")
    assert backend.calls == [
        ("role", "mail", "b.desktop"),
        ("reset", "terminal"),
        ("type", "application/pdf", "a.desktop"),
        ("reset-type", "application/pdf"),
    ]


def test_an_app_with_an_odd_id_and_a_missing_pacman_do_not_break_the_list(
    xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    """Found porting to Rust: Wine's ids (``Notepad++``) failed the whole list; a missing pacman escaped as OSError."""
    apps = [app("wine-Programs-Notepad++.desktop", "Notepad++", "/w"), app("viewer.desktop", "Viewer", "/v")]
    store = app_overrides.Overrides(xdg_env, [tmp_path])
    view = installed_apps.InstalledAppsPage(store, lambda: apps, lambda _files: {})
    assert [r.title for r in view.rows()] == ["Notepad++", "Viewer"]
    with pytest.raises(c.SettingError, match="is not a desktop file id"):
        view.rows()[0].actions[0].run("")

    def no_pacman(_files: object) -> dict[str, packages.PackageInfo]:
        raise FileNotFoundError(2, "No such file or directory", packages.PACMAN)

    broken = installed_apps.InstalledAppsPage(store, lambda: apps, no_pacman)
    with pytest.raises(c.SettingError, match=r"^\[Errno 2\] No such file or directory: '/usr/bin/pacman'$"):
        broken.rows()
