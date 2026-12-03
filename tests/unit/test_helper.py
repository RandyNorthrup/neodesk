"""AC-SEC-1: the root helper acts only on valid requests and refuses everything else, doing nothing."""

import re
from pathlib import Path
from typing import TYPE_CHECKING

import pytest
from hypothesis import given
from hypothesis import strategies as st

from neodesk.helper import main as helper

if TYPE_CHECKING:
    from collections.abc import Sequence

FIXTURE_QML = (Path(__file__).parents[1] / "fixtures" / "theme" / "Main.qml").read_text(encoding="utf-8")


class FakePacman:
    def __init__(self, installed: set[str], remove_exit: int = 0) -> None:
        self.installed = installed
        self.remove_exit = remove_exit
        self.calls: list[list[str]] = []

    def __call__(self, argv: Sequence[str]) -> int:
        self.calls.append(list(argv))
        if argv[1] == "-Qq":
            return 0 if argv[-1] in self.installed else 1
        return self.remove_exit


def _env(tmp_path: Path, pacman: FakePacman | None = None, current: str = "arch-black") -> helper.Environment:
    themes = tmp_path / "themes"
    (themes / "arch-black").mkdir(parents=True)
    (themes / "arch-black" / "Main.qml").write_text(FIXTURE_QML, encoding="utf-8")
    conf = tmp_path / "sddm.conf.d"
    conf.mkdir()
    (conf / "10-theme.conf").write_text(f"[Theme]\nCurrent={current}\n", encoding="utf-8")
    return helper.Environment(sddm_themes=themes, sddm_configs=(conf,), run=pacman or FakePacman(set()))


def test_sddm_theme_adopts_once_then_rerenders(tmp_path: Path) -> None:
    env = _env(tmp_path)
    folder = env.sddm_themes / "arch-black"
    assert helper.main(["sddm-theme", "rose-gold", "slate"], env) == helper.EXIT_OK
    qml = (folder / "Main.qml").read_text()
    assert '"#8a9db6"' in qml
    assert '"#738a9db6"' in qml, "ARGB alpha is kept"
    assert (folder / "Main.qml.before-neodesk").read_text() == FIXTURE_QML
    assert helper.main(["sddm-theme", "slate", "sand"], env) == helper.EXIT_OK  # FROM ignored once adopted
    assert '"#cdab7e"' in (folder / "Main.qml").read_text()
    assert (folder / "Main.qml.before-neodesk").read_text() == FIXTURE_QML
    assert helper.main(["sddm-restore"], env) == helper.EXIT_OK
    assert (folder / "Main.qml").read_text() == FIXTURE_QML
    assert not (folder / "Main.qml.neodesk-template").exists()


@pytest.mark.parametrize(
    "argv",
    [
        ["sddm-theme", "pink", "slate"],
        ["sddm-theme", "rose-gold", "../../etc"],
        ["sddm-theme", "rose-gold"],
        ["chmod", "777", "/"],
        [],
        ["sddm-restore", "extra"],
    ],
)
def test_invalid_requests_are_refused_and_change_nothing(tmp_path: Path, argv: list[str]) -> None:
    env = _env(tmp_path)
    before = {p: p.read_bytes() for p in (env.sddm_themes / "arch-black").iterdir()}
    assert helper.main(argv, env) == helper.EXIT_REFUSED
    assert {p: p.read_bytes() for p in (env.sddm_themes / "arch-black").iterdir()} == before


def test_restore_without_adoption_is_refused(tmp_path: Path) -> None:
    assert helper.main(["sddm-restore"], _env(tmp_path)) == helper.EXIT_REFUSED


def test_unsafe_active_theme_names_are_refused(tmp_path: Path) -> None:
    assert helper.main(["sddm-theme", "rose-gold", "slate"], _env(tmp_path, current="../x")) == helper.EXIT_REFUSED


def test_remove_package_runs_pacman_only_for_valid_installed_unprotected_names(tmp_path: Path) -> None:
    hostile = ("systemd", "gimp; rm -rf /", "-Rdd", "../x", "Gimp", "a b", "")
    pacman = FakePacman({"gimp", *hostile})  # "installed", so only validation can stop them
    env = _env(tmp_path, pacman)
    assert helper.main(["remove-package", "gimp"], env) == helper.EXIT_OK
    assert pacman.calls[-1] == ["/usr/bin/pacman", "-Rns", "--noconfirm", "--", "gimp"]
    assert helper.main(["remove-package", "vlc"], env) == helper.EXIT_REFUSED  # valid but not installed
    for name in hostile:
        calls_before = len(pacman.calls)
        assert helper.main(["remove-package", name], env) == helper.EXIT_REFUSED
        assert not any("-Rns" in c for c in pacman.calls[calls_before:])


def test_pacman_failure_is_reported(tmp_path: Path) -> None:
    assert helper.main(["remove-package", "gimp"], _env(tmp_path, FakePacman({"gimp"}, remove_exit=1))) == 1


@given(st.text(max_size=40))
def test_no_arbitrary_name_reaches_pacman_remove_unless_it_is_a_valid_package_name(name: str) -> None:
    pacman = FakePacman({name})
    try:
        helper.remove_package(name, helper.Environment(run=pacman))
    except helper.Refused:
        assert not any("-Rns" in c for c in pacman.calls)
        return
    # Independent oracle: Arch package names (lower case, digits, @ . _ + -, not starting with - or .).
    assert re.fullmatch(r"[a-z0-9@_+][a-z0-9@._+-]*", name)
    assert name not in helper.PROTECTED


def test_later_sddm_config_files_win_and_a_plain_file_is_read(tmp_path: Path) -> None:
    env = _env(tmp_path)
    (env.sddm_themes / "other").mkdir()
    (env.sddm_themes / "other" / "Main.qml").write_text(FIXTURE_QML)
    conf_dir = env.sddm_configs[0]
    (conf_dir / "20-later.conf").write_text("[General]\nCurrent=ignored\n[Theme]\nCurrent=other\n")
    plain = tmp_path / "sddm.conf"
    plain.write_text("[Theme]\nCurrent=arch-black\n")
    assert helper.active_sddm_theme(env) == env.sddm_themes / "other"
    env2 = helper.Environment(sddm_themes=env.sddm_themes, sddm_configs=(conf_dir, plain), run=env.run)
    assert helper.active_sddm_theme(env2) == env.sddm_themes / "arch-black"


def test_theme_without_main_qml_is_refused(tmp_path: Path) -> None:
    env = _env(tmp_path, current="missing")
    (env.sddm_themes / "missing").mkdir()
    assert helper.main(["sddm-theme", "rose-gold", "sand"], env) == helper.EXIT_REFUSED


def test_unwritable_theme_folder_is_a_failure_not_a_crash(tmp_path: Path) -> None:
    env = _env(tmp_path)
    folder = env.sddm_themes / "arch-black"
    folder.chmod(0o555)
    try:
        assert helper.main(["sddm-theme", "rose-gold", "sand"], env) == helper.EXIT_FAILED
    finally:
        folder.chmod(0o755)


def test_sddm_background_copies_a_real_image_and_selects_it(tmp_path: Path) -> None:
    env = _env(tmp_path)
    image = tmp_path / "login.png"
    image.write_bytes(b"\x89PNG\r\n\x1a\n" + b"pixels")
    folder = env.sddm_themes / "arch-black"
    (folder / "theme.conf.user").write_text("[General]\nbackground=old.png\nother=1\n")
    assert helper.main(["sddm-background", str(image)], env) == helper.EXIT_OK
    assert (folder / "neodesk-background.png").read_bytes() == image.read_bytes()
    conf = (folder / "theme.conf.user").read_text()
    assert "background=neodesk-background.png" in conf
    assert "background=old.png" not in conf
    assert "other=1" in conf
    assert (folder / "theme.conf.user.before-neodesk").read_text().startswith("[General]\nbackground=old.png")


@pytest.mark.parametrize(
    ("name", "content", "absolute"),
    [
        ("fake.png", b"<svg/>", True),
        ("big.png", b"\x89PNG\r\n\x1a\n" + b"0" * (helper.MAX_IMAGE_BYTES + 1), True),
        ("rel.png", b"\x89PNG\r\n\x1a\n", False),
        ("missing.png", None, True),
    ],
)
def test_sddm_background_refuses_anything_but_a_small_png_or_jpeg(
    tmp_path: Path,
    name: str,
    content: bytes | None,
    absolute: bool,  # noqa: FBT001
) -> None:
    env = _env(tmp_path)
    path = tmp_path / name
    if content is not None:
        path.write_bytes(content)
    argument = str(path) if absolute else name
    assert helper.main(["sddm-background", argument], env) == helper.EXIT_REFUSED
    assert not list((env.sddm_themes / "arch-black").glob("neodesk-background.*"))


def system_env(tmp_path: Path) -> tuple[helper.Environment, list[list[str]]]:
    calls: list[list[str]] = []

    def run(argv: Sequence[str]) -> int:
        calls.append(list(argv))
        return 0

    env = helper.Environment(
        logind_dir=tmp_path / "logind.conf.d",
        upower_dir=tmp_path / "UPower.conf.d",
        power_supply=tmp_path / "ps",
        tmpfiles_dir=tmp_path / "tmpfiles.d",
        faillock_conf=tmp_path / "faillock.conf",
        run=run,
    )
    return env, calls


def test_logind_settings_merge_into_one_drop_in_and_reload(tmp_path: Path) -> None:
    env, calls = system_env(tmp_path)
    assert helper.main(["logind", "HandleLidSwitch", "suspend"], env) == helper.EXIT_OK
    assert helper.main(["logind", "HandlePowerKey", "poweroff"], env) == helper.EXIT_OK
    assert helper.main(["logind", "HandleLidSwitch", "lock"], env) == helper.EXIT_OK
    text = (tmp_path / "logind.conf.d" / "80-neodesk.conf").read_text(encoding="utf-8")
    assert "[Login]\nHandleLidSwitch=lock\nHandlePowerKey=poweroff\n" in text
    assert calls == [["/usr/bin/systemctl", "kill", "--signal=SIGHUP", "systemd-logind.service"]] * 3


@pytest.mark.parametrize(
    "args",
    [
        ["logind", "KillUserProcesses", "suspend"],  # an allowed value: only the key is wrong
        ["logind", "HandleLidSwitch", "rm -rf /"],
        ["critical-action", "Suspend"],
        ["charge-limit", "49"],
        ["charge-limit", "101"],
        ["charge-limit", "80; reboot"],
        ["faillock", "11", "600"],
        ["faillock", "3", "3601"],
        ["faillock", "-1", "60"],
        ["logind", "HandleLidSwitch"],
    ],
)
def test_system_settings_outside_the_allowed_values_are_refused(tmp_path: Path, args: list[str]) -> None:
    env, calls = system_env(tmp_path)
    assert helper.main(args, env) == helper.EXIT_REFUSED
    assert calls == []
    assert not any(tmp_path.rglob("*.conf"))


def test_critical_battery_action(tmp_path: Path) -> None:
    env, calls = system_env(tmp_path)
    assert helper.main(["critical-action", "Hibernate"], env) == helper.EXIT_OK
    assert "CriticalPowerAction=Hibernate" in (tmp_path / "UPower.conf.d" / "80-neodesk.conf").read_text(
        encoding="utf-8"
    )
    assert calls == [["/usr/bin/systemctl", "restart", "upower.service"]]


def test_charge_limit_needs_a_battery_that_supports_it(tmp_path: Path) -> None:
    env, _ = system_env(tmp_path)
    assert helper.main(["charge-limit", "80"], env) == helper.EXIT_REFUSED
    limit = tmp_path / "ps" / "BAT0" / "charge_control_end_threshold"
    limit.parent.mkdir(parents=True)
    limit.write_text("100", encoding="utf-8")
    assert helper.main(["charge-limit", "80"], env) == helper.EXIT_OK
    assert limit.read_text(encoding="utf-8") == "80"
    boot = (tmp_path / "tmpfiles.d" / "neodesk-charge-limit.conf").read_text(encoding="utf-8")
    assert f"w {limit} - - - - 80" in boot


def test_faillock_keeps_other_settings_and_a_backup(tmp_path: Path) -> None:
    env, _ = system_env(tmp_path)
    original = "# deny = 3\nsilent\n# unlock_time = 600\naudit\n"
    (tmp_path / "faillock.conf").write_text(original, encoding="utf-8")
    assert helper.main(["faillock", "5", "300"], env) == helper.EXIT_OK
    assert helper.main(["faillock", "0", "0"], env) == helper.EXIT_OK
    assert (tmp_path / "faillock.conf").read_text(encoding="utf-8") == "silent\naudit\ndeny = 0\nunlock_time = 0\n"
    assert (tmp_path / "faillock.conf.before-neodesk").read_text(encoding="utf-8") == original


def test_time_servers(tmp_path: Path) -> None:
    env, calls = system_env(tmp_path)
    env = helper.Environment(timesyncd_dir=tmp_path / "timesyncd.conf.d", run=env.run)
    assert helper.main(["time-servers", "0.pool.ntp.org time.example.org"], env) == helper.EXIT_OK
    assert "NTP=0.pool.ntp.org time.example.org" in (tmp_path / "timesyncd.conf.d" / "80-neodesk.conf").read_text(
        encoding="utf-8"
    )
    assert helper.main(["time-servers", ""], env) == helper.EXIT_OK  # back to the distribution's servers
    assert helper.main(["time-servers", "a.org\nb.org"], env) == helper.EXIT_OK  # a newline only separates names
    assert "NTP=a.org b.org\n" in (tmp_path / "timesyncd.conf.d" / "80-neodesk.conf").read_text(encoding="utf-8")
    for bad in ("evil;reboot", "a b c d e f g h i", "-x.org", "x=y"):
        assert helper.main(["time-servers", bad], env) == helper.EXIT_REFUSED
    assert calls == [["/usr/bin/systemctl", "try-restart", "systemd-timesyncd.service"]] * 3


def test_sddm_background_replaces_an_older_image_and_adds_the_section(tmp_path: Path) -> None:
    env = _env(tmp_path)
    folder = env.sddm_themes / "arch-black"
    (folder / "neodesk-background.png").write_bytes(b"old")
    (folder / "theme.conf.user").write_text("mode=dark\n")
    jpeg = tmp_path / "login.jpg"
    jpeg.write_bytes(b"\xff\xd8\xff" + b"jpeg")
    assert helper.main(["sddm-background", str(jpeg)], env) == helper.EXIT_OK
    assert not (folder / "neodesk-background.png").exists()
    target = folder / "neodesk-background.jpg"
    assert target.read_bytes() == jpeg.read_bytes()
    assert target.stat().st_mode & 0o777 == 0o644
    assert (folder / "theme.conf.user").read_text() == "[General]\nbackground=neodesk-background.jpg\nmode=dark\n"
    assert (folder / "theme.conf.user").stat().st_mode & 0o777 == 0o644
    assert (folder / "theme.conf.user.before-neodesk").read_text() == "mode=dark\n"
    (folder / "theme.conf.user").unlink()
    assert helper.main(["sddm-background", str(jpeg)], env) == helper.EXIT_OK
    assert (folder / "theme.conf.user").read_text() == "[General]\nbackground=neodesk-background.jpg\n"


@pytest.mark.parametrize(
    ("argument", "message"),
    [("relative.png", "must be absolute"), ("/nonexistent/x.png", "is not a readable image of at most 20 MiB")],
)
def test_sddm_background_explains_why(
    tmp_path: Path, argument: str, message: str, capsys: pytest.CaptureFixture[str]
) -> None:
    assert helper.main(["sddm-background", argument], _env(tmp_path)) == helper.EXIT_REFUSED
    assert message in capsys.readouterr().err


def test_system_setting_messages(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    env, _ = system_env(tmp_path)
    for args, message in (
        (["charge-limit", "49"], "the charge limit is 50 to 100 %"),
        (["charge-limit", "80"], "this battery has no charge limit"),
        (["faillock", "11", "1"], "failed attempts are 0 (off) to 10"),
        (["faillock", "1", "3601"], "the lockout lasts 0 to 3600 seconds"),
        (["critical-action", "Suspend"], "is not one of Hibernate, HybridSleep, PowerOff"),
        (["logind", "HandlePowerKey", "dance"], "HandlePowerKey=dance is not an allowed logind setting"),
    ):
        assert helper.main(args, env) == helper.EXIT_REFUSED
        assert message in capsys.readouterr().err


def test_drop_ins_keep_earlier_keys_and_ignore_comments(tmp_path: Path) -> None:
    conf = tmp_path / "80-neodesk.conf"
    conf.write_text("# note=1\n[Login]\nA=1\nB = 2\n", encoding="utf-8")
    helper._set_keys(conf, "Login", {"B": "3", "C": "4"})
    assert (
        conf.read_text(encoding="utf-8") == "# Written by NeoDesk Settings; change it there.\n[Login]\nA=1\nB=3\nC=4\n"
    )


def test_wifi_monitor_switches_wireless_interfaces_and_stops_on_error(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    sys_net = tmp_path / "sys_net"
    (sys_net / "wlan0" / "wireless").mkdir(parents=True)
    (sys_net / "wlan1" / "phy80211").mkdir(parents=True)
    (sys_net / "eth0").mkdir(parents=True)
    calls: list[list[str]] = []

    def run(argv: Sequence[str]) -> int:
        calls.append(list(argv))
        return 0

    env = helper.Environment(sys_net=sys_net, run=run)
    assert helper.main(["wifi-monitor", "wlan0", "on"], env) == helper.EXIT_OK
    assert calls == [
        ["/usr/bin/nmcli", "device", "set", "wlan0", "managed", "no"],
        ["/usr/bin/ip", "link", "set", "wlan0", "down"],
        ["/usr/bin/iw", "dev", "wlan0", "set", "type", "monitor"],
        ["/usr/bin/ip", "link", "set", "wlan0", "up"],
    ]
    calls.clear()
    assert helper.main(["wifi-monitor", "wlan1", "off"], env) == helper.EXIT_OK
    assert calls == [
        ["/usr/bin/ip", "link", "set", "wlan1", "down"],
        ["/usr/bin/iw", "dev", "wlan1", "set", "type", "managed"],
        ["/usr/bin/ip", "link", "set", "wlan1", "up"],
        ["/usr/bin/nmcli", "device", "set", "wlan1", "managed", "yes"],
    ]

    # Non-zero exit from any command stops immediately and reports EXIT_FAILED.
    fail_calls: list[list[str]] = []

    def fail_on_iw(argv: Sequence[str]) -> int:
        fail_calls.append(list(argv))
        return 2 if argv[0] == "/usr/bin/iw" else 0

    env_fail = helper.Environment(sys_net=sys_net, run=fail_on_iw)
    assert helper.main(["wifi-monitor", "wlan0", "on"], env_fail) == helper.EXIT_FAILED
    assert len(fail_calls) == 3
    assert "exited with status 2" in capsys.readouterr().err


@pytest.mark.parametrize(
    "argv",
    [
        ["wifi-monitor", "eth0", "on"],
        ["wifi-monitor", "missing0", "on"],
        ["wifi-monitor", "../wlan0", "on"],
        ["wifi-monitor", "wlan0;reboot", "on"],
        ["wifi-monitor", "-wlan0", "on"],
        ["wifi-monitor", "a" * 20, "on"],
        ["wifi-monitor", "wlan0", "monitor"],
        ["wifi-monitor", "wlan0"],
        ["wifi-monitor", "wlan0", "on", "extra"],
    ],
)
def test_wifi_monitor_refuses_invalid_or_non_wireless_requests(tmp_path: Path, argv: list[str]) -> None:
    sys_net = tmp_path / "sys_net"
    (sys_net / "wlan0" / "wireless").mkdir(parents=True)
    (sys_net / "eth0").mkdir(parents=True)
    calls: list[list[str]] = []

    def run(argv: Sequence[str]) -> int:
        calls.append(list(argv))
        return 0

    env = helper.Environment(sys_net=sys_net, run=run)
    assert helper.main(argv, env) == helper.EXIT_REFUSED
    assert calls == []


def test_service_controls_validated_system_units(capsys: pytest.CaptureFixture[str]) -> None:
    calls: list[list[str]] = []

    def run(argv: Sequence[str]) -> int:
        calls.append(list(argv))
        return 0

    env = helper.Environment(run=run)
    for action in ("start", "stop", "restart", "reload"):
        assert helper.main(["service", action, "bluetooth.service"], env) == helper.EXIT_OK
    assert helper.main(["service", "restart", "getty@tty1.service"], env) == helper.EXIT_OK
    assert calls == [
        ["/usr/bin/systemctl", "start", "--", "bluetooth.service"],
        ["/usr/bin/systemctl", "stop", "--", "bluetooth.service"],
        ["/usr/bin/systemctl", "restart", "--", "bluetooth.service"],
        ["/usr/bin/systemctl", "reload", "--", "bluetooth.service"],
        ["/usr/bin/systemctl", "restart", "--", "getty@tty1.service"],
    ]

    env_fail = helper.Environment(run=lambda _argv: 5)
    assert helper.main(["service", "restart", "bluetooth.service"], env_fail) == helper.EXIT_FAILED
    assert "exited with status 5" in capsys.readouterr().err


@pytest.mark.parametrize(
    "argv",
    [
        ["service", "enable", "bluetooth.service"],
        ["service", "mask", "bluetooth.service"],
        ["service", "stop", "dbus.service"],
        ["service", "stop", "polkit.service"],
        ["service", "restart", "bluetooth"],
        ["service", "restart", "bluetooth.socket"],
        ["service", "restart", "../evil.service"],
        ["service", "restart", "-flag.service"],
        ["service", "restart", "foo;reboot.service"],
        ["service", "restart", f"{'a' * 130}.service"],
        ["service", "restart"],
    ],
)
def test_service_refuses_invalid_actions_units_or_protected_stops(argv: list[str]) -> None:
    calls: list[list[str]] = []

    def run(cmd: Sequence[str]) -> int:
        calls.append(list(cmd))
        return 0

    env = helper.Environment(run=run)
    assert helper.main(argv, env) == helper.EXIT_REFUSED
    assert calls == []
