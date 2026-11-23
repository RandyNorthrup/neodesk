"""Settings plumbing: config context, wallpaper choices, lock-screen image, About facts, mimeapps.list, errors."""

from pathlib import Path

import pytest
from gi.repository import Gio, GLib

from neodesk import config, dbus_error, paths
from neodesk.settings import controls as c
from neodesk.settings.backends import about, power
from neodesk.settings.backends import default_apps as da
from neodesk.settings.backends import wallpaper as wp
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop

PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 32


def test_context_saves_validates_and_notifies(xdg_env: paths.XdgDirs) -> None:
    desktop = Desktop(xdg_env)
    seen: list[str] = []
    desktop.on_config_changed.append(lambda cfg: seen.append(cfg.dock.monitor))
    desktop.set_config("dock", "monitor", "eDP-1")
    assert config.load(xdg_env.config_file).dock.monitor == "eDP-1"
    assert seen == ["eDP-1"]
    assert desktop.getter("dock", "monitor")() == "eDP-1"
    with pytest.raises(c.SettingError, match="from 40 to 400"):
        desktop.set_config("dock", "wake_distance", 5)
    assert seen == ["eDP-1"], "a rejected value notifies nobody"
    xdg_env.config_file.write_text("[dock]\nnope = 1\n")
    with pytest.raises(c.SettingError, match="unknown key"):
        desktop.load()


def test_images_and_colours_are_checked(tmp_path: Path) -> None:
    (tmp_path / "a.png").write_bytes(PNG)
    (tmp_path / "notes.txt").write_text("x")
    assert wp.check_image("~/a.png", tmp_path) == tmp_path / "a.png"
    for bad in ("~/notes.txt", "~/missing.png", "relative.png"):
        with pytest.raises(c.SettingError):
            wp.check_image(bad, tmp_path)
    assert wp.check_colour(" #ABCDEF ") == "#abcdef"
    with pytest.raises(c.SettingError, match="not a colour"):
        wp.check_colour("red")


def test_background_choice_order(tmp_path: Path) -> None:
    for name in ("one.png", "two.png", "three.jpg"):
        (tmp_path / "shows" / name).parent.mkdir(exist_ok=True)
        (tmp_path / "shows" / name).write_bytes(PNG)
    (tmp_path / "wide.png").write_bytes(PNG)
    (tmp_path / "main.png").write_bytes(PNG)
    monitors = ("HDMI-A-1=~/wide.png", "DP-2=~/gone.png")
    base = config.WallpaperConfig(mode="image", image="~/main.png", per_monitor=monitors)
    assert wp.background(base, "HDMI-A-1", tmp_path).image == tmp_path / "wide.png"
    assert wp.background(base, "DP-2", tmp_path).image == tmp_path / "main.png", "a missing file falls back"
    shows = config.WallpaperConfig(mode="image", slideshow_folder="~/shows", slideshow_minutes=10)
    order = [wp.background(shows, "eDP-1", tmp_path, now=i * 600.0).image for i in range(4)]
    assert [p.name for p in order if p] == ["one.png", "three.jpg", "two.png", "one.png"]
    colour = config.WallpaperConfig(mode="colour", colour="#112233", image="~/main.png")
    assert wp.background(colour, "eDP-1", tmp_path) == wp.Background(None, "#112233", "fill")


def test_lock_image_is_set_in_the_background_block() -> None:
    conf = "background {\n    color = rgba(000000ff)\n    path = /old.png\n}\ninput-field {\n    path = keep\n}\n"
    changed = wp.with_lock_image(conf, Path("/new.png"))
    assert "    path = /new.png\n}" in changed
    assert "path = keep" in changed
    assert wp.lock_image(changed) == "/new.png"
    added = wp.with_lock_image("background {\n    color = rgba(000000ff)\n}\n", Path("/n.png"))
    assert wp.lock_image(added) == "/n.png"
    created = wp.with_lock_image("label {\n}\n", Path("/n.png"))
    assert created.endswith("background {\n    path = /n.png\n}\n")
    assert wp.lock_image("label {}\n") == ""


def test_about_facts_from_files(tmp_path: Path) -> None:
    (tmp_path / "os-release").write_text('NAME="Arch"\nPRETTY_NAME="Arch Linux"\n')
    (tmp_path / "cpuinfo").write_text("processor : 0\nmodel name : Test CPU 3000\n")
    (tmp_path / "meminfo").write_text("MemTotal:       16384000 kB\n")
    (tmp_path / "dmi").mkdir()
    (tmp_path / "dmi" / "sys_vendor").write_text("Apple Inc.\n")
    (tmp_path / "dmi" / "product_name").write_text("MacBookAir8,1\n")
    assert about.os_name((tmp_path / "os-release",)) == "Arch Linux"
    assert about.cpu(tmp_path / "cpuinfo").startswith("Test CPU 3000 × ")  # noqa: RUF001
    assert about.memory(tmp_path / "meminfo") == "15.6 GiB"
    assert about.memory(tmp_path / "missing") == "Unknown"
    assert about.model_name(tmp_path / "dmi") == "Apple Inc. MacBookAir8,1"
    assert about.model_name(tmp_path / "nothing") == "Unknown"
    assert "GiB used of" in about.storage(tmp_path)
    assert about.version()


def test_hostname_validation_never_reaches_dbus() -> None:
    def no_bus() -> object:
        msg = "must not connect"
        raise AssertionError(msg)

    name = about.Hostname(bus=no_bus)  # type: ignore[arg-type]
    for bad in ("", "   ", "x" * 65):
        with pytest.raises(c.SettingError, match="1 to 64"):
            name.set(bad)


def test_gtk_settings_refuse_values_their_schema_does_not_allow() -> None:
    """AC-APPEARANCE-1, AC-DATETIME-1: an out-of-range GTK setting is refused as such (not as "locked"), unchanged."""
    gtk = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
    gtk.set("clock-format", "12h")
    gtk.set_number("text-scaling-factor", 1.5)
    with pytest.raises(c.SettingError, match="'13h' is not a valid clock-format"):
        gtk.set("clock-format", "13h")
    with pytest.raises(c.SettingError, match=r"9\.0 is not a valid text-scaling-factor"):
        gtk.set_number("text-scaling-factor", 9.0)
    assert (gtk.get("clock-format"), gtk.get_number("text-scaling-factor")) == ("12h", 1.5)


def test_a_services_error_is_shown_as_it_wrote_it() -> None:
    """A refusal reads as the service wrote it, without GDBus's "GDBus.Error:<name>: " in front."""
    remote = Gio.DBusError.new_for_dbus_error("org.freedesktop.DBus.Error.AccessDenied", "Not allowed: ask: twice")
    assert remote.message == "GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: Not allowed: ask: twice"
    assert dbus_error.plain(remote) == "Not allowed: ask: twice", "only the prefix goes, colons in the text stay"
    local: GLib.Error = GLib.Error.new_literal(
        Gio.io_error_quark(), "Timeout was reached", int(Gio.IOErrorEnum.TIMED_OUT)
    )
    assert dbus_error.plain(local) == "Timeout was reached"


MIMEAPPS = """# Written by hand: keep these notes
[Default Applications]
x-scheme-handler/steam=steam.desktop
image/png = viewer-one.desktop
application/x-foo=foo.desktop;

[Added Associations]
image/png=viewer-two.desktop;viewer-one.desktop;
text/plain=editor.desktop;

[Removed Associations]
image/jpeg=viewer-two.desktop;
"""


def test_only_the_chosen_default_lines_change() -> None:
    """AC-DEF-2: a default is set or removed on its own line; other lines, groups and comments stay byte for byte."""
    changed = da.with_defaults(MIMEAPPS, {"image/png": "viewer-two.desktop"})
    assert changed == MIMEAPPS.replace("image/png = viewer-one.desktop\n", "image/png=viewer-two.desktop\n")
    added = da.with_defaults(MIMEAPPS, {"text/plain": "editor.desktop"})
    assert added == MIMEAPPS.replace("foo.desktop;\n", "foo.desktop;\ntext/plain=editor.desktop\n"), (
        "a new default goes at the end of [Default Applications], not under [Added Associations]"
    )
    removed = da.with_defaults(MIMEAPPS, {"image/png": None, "text/plain": None, "audio/flac": None})
    assert removed == MIMEAPPS.replace("image/png = viewer-one.desktop\n", ""), (
        "a reset removes only the default: the user's own [Added Associations] for the type stay"
    )
    assert da.with_defaults(MIMEAPPS, {"audio/flac": None}) == MIMEAPPS, "nothing to change: the same bytes"
    assert da.with_defaults("", {"image/png": "v.desktop"}) == "[Default Applications]\nimage/png=v.desktop\n"
    no_group = "[Added Associations]\nimage/png=v.desktop;"  # and no line break at the end
    assert da.with_defaults(no_group, {"image/png": "v.desktop"}) == (
        "[Added Associations]\nimage/png=v.desktop;\n\n[Default Applications]\nimage/png=v.desktop\n"
    )
    twice = "[Default Applications]\nimage/png=a.desktop\nimage/png=b.desktop\n"
    assert da.with_defaults(twice, {"image/png": "c.desktop"}) == "[Default Applications]\nimage/png=c.desktop\n"


def test_defaults_are_written_into_the_users_mimeapps_list(tmp_path: Path) -> None:
    """AC-DEF-2: resetting every role leaves the rest of the user's mimeapps.list as it was."""
    (tmp_path / da.MIMEAPPS).write_text(MIMEAPPS, encoding="utf-8")
    (tmp_path / "xdg-terminals.list").write_text("kitty.desktop\n", encoding="utf-8")
    backend = da.DefaultApps(tmp_path)
    role_types = [t for role in da.ROLES for t in role.types]
    assert backend.reset_all(role_types) == len(role_types)
    assert (tmp_path / da.MIMEAPPS).read_text(encoding="utf-8") == MIMEAPPS.replace(
        "image/png = viewer-one.desktop\n", ""
    )
    assert not (tmp_path / "xdg-terminals.list").exists()
    (tmp_path / da.MIMEAPPS).unlink()
    backend.reset_role(da.ROLES[0])
    assert not (tmp_path / da.MIMEAPPS).exists(), "nothing to reset: no file is made"


def test_a_terminal_list_that_cannot_be_removed_is_the_pages_message(tmp_path: Path) -> None:
    """Found porting to Rust: Reset of the terminal let the OSError through instead of showing it."""
    (tmp_path / "xdg-terminals.list").mkdir()
    with pytest.raises(c.SettingError, match=r"^\[Errno 21\] Is a directory: "):
        da.DefaultApps(tmp_path).reset_role(da.TERMINAL)


def test_a_terminal_list_that_is_not_text_is_no_preference(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Found porting to Rust: a list that is not UTF-8 raised UnicodeDecodeError instead of meaning no preference."""
    (tmp_path / "xdg-terminals.list").write_bytes(b"\xffkitty.desktop\n")
    backend = da.DefaultApps(tmp_path)
    assert backend.terminal() == ""
    monkeypatch.setattr(backend, "role_apps", lambda _role: [("foot.desktop", "Foot")])
    backend.set_terminal("foot.desktop")
    assert (tmp_path / "xdg-terminals.list").read_text(encoding="utf-8") == "foot.desktop\n"


def test_a_config_file_that_is_not_text_is_skipped(tmp_path: Path) -> None:
    """Defect fixed: one logind drop-in that is not UTF-8 failed the whole Power page instead of being skipped."""
    (tmp_path / "conf.d").mkdir()
    (tmp_path / "logind.conf").write_text("[Login]\nHandleLidSwitch=lock\n", encoding="utf-8")
    (tmp_path / "conf.d" / "50-broken.conf").write_bytes(b"HandleLidSwitch=\xff\xfe\n")
    (tmp_path / "conf.d" / "60-later.conf").write_text("HandlePowerKey=ignore\n", encoding="utf-8")
    files = (tmp_path / "logind.conf", tmp_path / "conf.d")
    assert power.effective(files, "HandleLidSwitch") == "lock"
    assert power.effective(files, "HandlePowerKey") == "ignore"
