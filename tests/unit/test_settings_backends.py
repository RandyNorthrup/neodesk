"""Settings plumbing: config context, wallpaper choices, lock-screen image, About facts."""

from pathlib import Path

import pytest

from neodesk import config, paths
from neodesk.settings import controls as c
from neodesk.settings.backends import about
from neodesk.settings.backends import wallpaper as wp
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
