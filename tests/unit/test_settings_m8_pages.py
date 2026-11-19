"""AC-POWER-1/2, AC-LOCK-1/2, AC-NOTIFY-1/2: each control changes its real setting through its backend."""

from pathlib import Path
from typing import Any

import pytest

from neodesk import config, paths
from neodesk.helper import client
from neodesk.settings import controls as c
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import notifications as nt
from neodesk.settings.context import Desktop
from neodesk.settings.pages import lock, notifications, power
from neodesk.settings.pages.wallpaper_page import Wallpaper
from neodesk.theme import model
from tests.settings_fakes import FakeFingerprints, FakePower
from tests.unit.test_backend_idle_notify import MAKO, Commands


def controls(sections: list[c.Section]) -> dict[str, Any]:
    return {control.label: control for s in sections for control in s.controls}


@pytest.fixture
def desktop(xdg_env: paths.XdgDirs) -> Desktop:
    return Desktop(xdg_env)


def test_power_page(tmp_path: Path) -> None:
    backend, commands = FakePower(), Commands()
    page = power.PowerPage(backend, idl.Idle(tmp_path, commands))  # type: ignore[arg-type]
    found = controls([*page.basic(), *page.advanced()])
    assert found["Battery"].get() == "64 % · On battery · 2 h 15 min left"
    assert found["Battery health"].get() == "91 % of its original capacity"
    found["Power mode"].set("performance")
    found["Keep awake"].set(True)
    assert (backend.active, backend.awake) == ("performance", True)
    found["Turn the screen off after"].set("5")
    found["Sleep after"].set("60")
    found["Lock the screen after"].set("2")
    assert page.idle.read() == idl.IdleSettings(2, 5, 60, lock_on_suspend=False)  # nothing configured before
    found["When the lid is closed"].set("lock")
    found["Power button"].set("ignore")
    found["When the battery is almost empty"].set("Hibernate")
    found["Stop charging at"].set(75)
    assert backend.calls == [
        ("button", "HandleLidSwitch", "lock"),
        ("button", "HandlePowerKey", "ignore"),
        ("critical", "Hibernate"),
        ("charge", "75"),
    ]
    assert found["Power button"].options()[0] == ("custom-thing", "custom-thing (set elsewhere)")
    assert found["When the lid is closed"].options()[0] == ("suspend", "Sleep")


def test_power_page_without_battery_or_charge_limit(tmp_path: Path) -> None:
    page = power.PowerPage(FakePower(battery=False, charge_limit=None), idl.Idle(tmp_path, Commands()))  # type: ignore[arg-type]
    found = controls([*page.basic(), *page.advanced()])
    assert (found["Battery"].get(), found["Battery health"].get()) == ("No battery", "Not reported")
    assert found["Battery charge limit"].get() == "This battery cannot limit charging"
    assert power.minute_options()[:3] == [("0", "Never"), ("1", "1 minute"), ("2", "2 minutes")]


def lock_page(desktop: Desktop, tmp_path: Path, applied: list[model.Theme]) -> tuple[lock.LockPage, FakeFingerprints]:
    prints = FakeFingerprints()
    themes = tmp_path / "themes"
    (themes / "listing").mkdir(parents=True)
    (themes / "listing" / "Main.qml").write_text("ListView { model: userModel }", encoding="utf-8")
    files = lock.SystemFiles(faillock_conf=tmp_path / "faillock.conf", sddm_themes=themes)
    sources = lock.Sources(
        desktop,
        idl.Idle(tmp_path, Commands()),
        prints,  # type: ignore[arg-type]
        Wallpaper(desktop),
        applied.append,
        files,
    )
    return lock.LockPage(sources), prints


def test_lock_page_locking_and_fingerprints(desktop: Desktop, tmp_path: Path) -> None:
    page, prints = lock_page(desktop, tmp_path, [])
    found = controls([*page.basic(), *page.advanced()])
    found["Lock the screen after"].set("15")
    found["Lock when going to sleep"].set(False)
    assert page.s.idle.read() == idl.IdleSettings(15, 0, 0, lock_on_suspend=False)
    rows = found["Saved fingerprints"].rows()
    assert [(r.title, [a.label for a in r.actions]) for r in rows] == [("Right index finger", ["Remove"])]
    rows[0].actions[0].run("")
    notes: list[str] = []
    desktop.on_message.append(notes.append)
    assert found["Add a fingerprint"].run() == "Touch the sensor with your left index finger"
    assert notes == ["Touch the sensor again", "Fingerprint saved"]
    assert prints.saved == ["left-index-finger"]
    page.enrolling = True
    assert found["Add a fingerprint"].run() == "Stopped adding a fingerprint"
    assert prints.cancelled == 1


def test_login_theme_follows_or_stays(desktop: Desktop, tmp_path: Path) -> None:
    applied: list[model.Theme] = []
    page, _ = lock_page(desktop, tmp_path, applied)
    found = controls(page.advanced())
    assert found["Login screen theme"].get() == lock.FOLLOW  # sddm is themed with the desktop by default
    found["Login screen theme"].set("slate")
    assert "sddm" not in desktop.load().appearance.themed_surfaces
    found["Login screen theme"].set(lock.FOLLOW)
    assert desktop.load().appearance.themed_surfaces.count("sddm") == 1
    assert [t.key for t in applied] == ["slate", config.DEFAULT.appearance.theme]


def test_lockout_and_user_list(desktop: Desktop, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    page, _ = lock_page(desktop, tmp_path, [])
    asked: list[list[str]] = []

    def fake(argv: Any) -> tuple[int, str]:  # noqa: ANN401
        asked.append(list(argv)[2:])
        return 0, ""

    monkeypatch.setattr(client, "run_status", fake)
    found = controls(page.advanced())
    assert (found["Lock the account after"].get(), found["Locked for"].get()) == ("3", "600")
    (tmp_path / "faillock.conf").write_text("deny = 5\n# unlock_time = 1\nunlock_time = 300\n", encoding="utf-8")
    assert (found["Lock the account after"].get(), found["Locked for"].get()) == ("5", "300")
    found["Lock the account after"].set("10")
    found["Locked for"].set("0")
    assert asked == [["faillock", "10", "300"], ["faillock", "5", "0"]]
    assert lock.lockout_label(60) == "1 minute"
    assert found["User list"].get() == "This login theme asks for a name instead of listing users"
    assert lock.has_user_list(tmp_path / "missing") is False


def test_notifications_page(desktop: Desktop, tmp_path: Path) -> None:
    conf = tmp_path / "mako"
    conf.write_text(MAKO, encoding="utf-8")
    history = '[{"app_name": "kitty", "summary": "Build done"}, {"app_name": "Spotify", "summary": "Song"}]'
    commands = Commands({"makoctl history -j": history, "makoctl mode": "default"})
    page = notifications.NotificationsPage(desktop, nt.Notifications(conf, tmp_path / "t", lambda: None, commands))
    found = controls([*page.basic(), *page.advanced()])
    assert found["Do not disturb"].get() is False
    found["Do not disturb"].set(True)
    assert found["Position"].get() == "bottom-left"
    found["Position"].set("top-right")
    assert found["Position"].get() == "top-right"
    rows = {r.title: r for r in found["Apps"].rows()}
    assert list(rows) == ["kitty", "Spotify"]
    assert rows["Spotify"].actions[0].run("") == "Spotify muted"
    assert '[app-name="Spotify"]' in conf.read_text(encoding="utf-8")
    assert [r.detail for r in found["Apps"].rows()] == ["Allowed", "Muted"]
    assert found["Apps"].rows()[1].actions[0].run("") == "Spotify allowed"
    found["Notifications go away after"].set("0")
    found["Keep in history"].set("50")
    assert desktop.load().notifications == config.NotificationsConfig("top-right", 0, 50, ())
    assert [(r.title, r.detail) for r in found["Recent"].rows()] == [("Build done", "kitty"), ("Song", "Spotify")]
    assert found["Show the last one again"].run() == "Shown again"
    assert ["makoctl", "mode", "-a", "do-not-disturb"] in commands.calls
