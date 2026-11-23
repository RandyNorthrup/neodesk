"""The key OSD: its arithmetic, its cards, the media player it picks, and the change made without the warm host.

Expected values are worked out from desktop-osd's rules (its step sizes and floors, wpctl's volume steps), not read
back from the code under test.
"""

import os
import socket
import threading
import time
from collections.abc import Callable
from pathlib import Path
from typing import override

import pytest
from gi.repository import GLib

from neodesk import cli, ipc, paths
from neodesk.bar import audio
from neodesk.osd import actions, cards, keys
from neodesk.osd.players import PlayerError, Players
from neodesk.settings.backends.backlight import Backlight, stepped
from neodesk.settings.controls import SettingError

# --- lights -------------------------------------------------------------------------------------------------------


# (current, top, steps, step %, lowest) -> after
@pytest.mark.parametrize(
    ("row", "after"),
    [
        ((40, 80, 1, 5, 2), 44),  # 5 % of 80 is 4
        ((40, 80, -1, 5, 2), 36),
        ((78, 80, 1, 5, 2), 80),  # up stops at the top
        ((80, 80, 1, 5, 2), 80),
        ((5, 80, -1, 5, 2), 2),  # down stops at the screen's floor, never dark
        ((2, 80, -1, 5, 2), 2),
        ((256, 512, -1, 10, 0), 205),  # 10 % of 512 is 51 (rounded down)
        ((30, 512, -1, 10, 0), 0),  # a keyboard may go off
        ((0, 10, 1, 5, 0), 1),  # 5 % of 10 is under one unit: a step is at least one
        ((40, 80, 3, 5, 2), 52),
    ],
)
def test_a_light_steps_as_desktop_osd_stepped(row: tuple[int, int, int, int, int], after: int) -> None:
    assert stepped(*row) == after


class Logind:
    """logind's SetBrightness: writes the level, as the real one writes sysfs; or refuses."""

    def __init__(self, root: Path, *, refuse: bool = False) -> None:
        self.root, self.refuse = root, refuse
        self.calls: list[tuple[str, str, int]] = []

    def call_sync(self, *args: object) -> None:
        params = args[4]
        assert isinstance(params, GLib.Variant)
        subsystem, device, value = params.unpack()
        self.calls.append((subsystem, device, value))
        if self.refuse:
            msg = "Not allowed"
            raise GLib.Error(msg)
        (self.root / device / "brightness").write_text(f"{value}\n", encoding="utf-8")


def light(root: Path, name: str, level: int, top: int) -> Path:
    folder = root / name
    folder.mkdir(parents=True)
    (folder / "max_brightness").write_text(f"{top}\n", encoding="utf-8")
    (folder / "brightness").write_text(f"{level}\n", encoding="utf-8")
    return folder


def test_a_light_is_stepped_through_logind_and_read_back(tmp_path: Path) -> None:
    light(tmp_path, "acpi_video0", 40, 80)
    bus = Logind(tmp_path)
    screen = actions.Light(Backlight("backlight", tmp_path, bus=bus), 5, 2)  # type: ignore[arg-type]
    assert screen.step(1) == 55  # 44 of 80
    assert bus.calls == [("backlight", "acpi_video0", 44)]
    assert screen.percent() == 55
    assert screen.step(-1) == 50


def test_a_light_at_its_end_is_not_asked_to_change(tmp_path: Path) -> None:
    light(tmp_path, "acpi_video0", 80, 80)
    bus = Logind(tmp_path)
    assert actions.Light(Backlight("backlight", tmp_path, bus=bus), 5, 2).step(1) == 100  # type: ignore[arg-type]
    assert bus.calls == []


def test_a_light_shows_what_the_device_has_after_the_change(tmp_path: Path) -> None:
    """Logind may set a different level than asked (a driver rounds): the card shows the device's."""
    light(tmp_path, "kbd_backlight", 256, 512)

    class Rounding(Logind):
        @override
        def call_sync(self, *args: object) -> None:
            super().call_sync(*args)
            (self.root / "kbd_backlight" / "brightness").write_text("200\n", encoding="utf-8")

    keyboard = actions.Light(Backlight("leds", tmp_path, "kbd", bus=Rounding(tmp_path)), 10, 0)  # type: ignore[arg-type]
    assert keyboard.step(-1) == 39  # 200 of 512, not the 205 asked for


def test_a_missing_unreadable_or_refused_light_is_an_error(tmp_path: Path) -> None:
    nowhere = actions.Light(Backlight("backlight", tmp_path / "none", bus=Logind(tmp_path)), 5, 2)  # type: ignore[arg-type]
    with pytest.raises(SettingError, match="cannot be adjusted"):
        nowhere.step(1)
    with pytest.raises(SettingError, match="cannot be adjusted"):
        nowhere.percent()
    broken = light(tmp_path, "broken", 1, 80)
    (broken / "brightness").write_text("lots\n", encoding="utf-8")
    with pytest.raises(SettingError, match="broken could not be read"):
        actions.Light(Backlight("backlight", tmp_path, "broken", bus=Logind(tmp_path)), 5, 2).step(1)  # type: ignore[arg-type]
    light(tmp_path, "dark", 0, 0)
    with pytest.raises(SettingError, match="no brightness range"):
        actions.Light(Backlight("backlight", tmp_path, "dark", bus=Logind(tmp_path)), 5, 2).step(1)  # type: ignore[arg-type]
    light(tmp_path, "locked", 10, 80)
    refusing = Logind(tmp_path, refuse=True)
    with pytest.raises(SettingError, match="was not changed: Not allowed"):
        actions.Light(Backlight("backlight", tmp_path, "locked", bus=refusing), 5, 2).step(1)  # type: ignore[arg-type]


# --- volume ---------------------------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("before", "action", "after"),
    [
        (audio.Level(0.40, muted=False), "volume-up", audio.Level(0.45, muted=False)),
        (audio.Level(0.40, muted=False), "volume-down", audio.Level(0.35, muted=False)),
        (audio.Level(0.98, muted=False), "volume-up", audio.Level(1.0, muted=False)),  # stops at 100 %
        (audio.Level(1.30, muted=False), "volume-up", audio.Level(1.0, muted=False)),  # louder: brought down to it
        (audio.Level(1.30, muted=False), "volume-down", audio.Level(1.25, muted=False)),  # down has no limit
        (audio.Level(0.02, muted=False), "volume-down", audio.Level(0.0, muted=False)),  # never below 0
        (audio.Level(0.40, muted=True), "volume-up", audio.Level(0.45, muted=True)),  # a step does not unmute
        (audio.Level(0.40, muted=False), "mute", audio.Level(0.40, muted=True)),
        (audio.Level(0.40, muted=True), "mute", audio.Level(0.40, muted=False)),
    ],
)
def test_volume_keys_step_as_wpctl_does(before: audio.Level, action: str, after: audio.Level) -> None:
    assert actions.volume_after(before, action).matches(after)


def test_only_volume_keys_change_the_volume() -> None:
    with pytest.raises(ValueError, match="'media-next' is not a volume key"):
        actions.volume_after(audio.Level(0.5, muted=False), "media-next")


@pytest.mark.parametrize(
    ("volume", "percent"), [(0.4, 40), (0.333, 33), (0.383, 38), (0.385, 39), (0.3999633864824963, 40)]
)
def test_the_volume_is_shown_as_wpctl_prints_it(volume: float, percent: int) -> None:
    assert audio.percent_of(volume) == percent


# --- cards ----------------------------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("percent", "muted", "icon"),
    [
        (0, False, "audio-volume-muted-symbolic"),
        (1, False, "audio-volume-low-symbolic"),
        (33, False, "audio-volume-low-symbolic"),
        (34, False, "audio-volume-medium-symbolic"),
        (66, False, "audio-volume-medium-symbolic"),
        (67, False, "audio-volume-high-symbolic"),
        (100, False, "audio-volume-high-symbolic"),
        (80, True, "audio-volume-muted-symbolic"),
    ],
)
def test_the_speaker_icon_follows_the_volume(percent: int, muted: bool, icon: str) -> None:  # noqa: FBT001
    assert cards.volume_icon(percent, muted=muted) == icon


def test_level_cards() -> None:
    assert cards.brightness_card(55) == cards.Card(
        "brightness", "display-brightness-symbolic", "Brightness", "55%", "", 0.55, dimmed=False
    )
    assert cards.keyboard_card(40) == cards.Card(
        "kbd", "keyboard-brightness-symbolic", "Keyboard backlight", "40%", "", 0.4, dimmed=False
    )
    assert cards.keyboard_card(0) == cards.Card(
        "kbd", "keyboard-brightness-symbolic", "Keyboard backlight", "Off", "", 0.0, dimmed=True
    )
    assert cards.volume_card(45, muted=False, device="MacBook speakers") == cards.Card(
        "volume", "audio-volume-medium-symbolic", "Volume", "45%", "MacBook speakers", 0.45, dimmed=False
    )
    assert cards.volume_card(45, muted=True, device="Test sink") == cards.Card(
        "volume", "audio-volume-muted-symbolic", "Volume", "Muted", "Test sink", 0.45, dimmed=True
    )
    assert cards.no_output_card() == cards.Card(
        "volume", "audio-volume-muted-symbolic", "Volume", "0%", "No output", 0.0, dimmed=False
    )


SONG = cards.MediaState("Playing", "Song", "Artist A, Artist B", "Player")


def test_media_cards() -> None:
    assert cards.media_card(None) == cards.Card(
        "media", "audio-x-generic-symbolic", "No media player", "", "Nothing to control", None, dimmed=True
    )
    assert cards.media_card(SONG) == cards.Card(
        "media", "media-playback-start-symbolic", "Song", "Playing", "Artist A, Artist B · Player", None, dimmed=False
    )
    paused = cards.MediaState("Paused", "", "", "Player")
    assert cards.media_card(paused) == cards.Card(
        "media", "media-playback-pause-symbolic", "Player", "Paused", "Player", None, dimmed=True
    )
    assert cards.media_card(cards.MediaState("Stopped", "S", "", "P")).icon == "media-playback-stop-symbolic"
    assert cards.media_card(cards.MediaState("Odd", "S", "", "P")).icon == "audio-x-generic-symbolic"
    assert cards.media_card(SONG, "next").icon == "media-skip-forward-symbolic"
    assert cards.media_card(SONG, "previous").icon == "media-skip-backward-symbolic"
    assert cards.media_card(SONG, "play-pause").icon == "media-playback-start-symbolic"


def test_a_player_that_has_not_reported_play_pause_is_shown_where_it_is_going() -> None:
    assert cards.expected(SONG, "play-pause", "Playing").status == "Paused"
    paused = cards.MediaState("Paused", "Song", "", "Player")
    assert cards.expected(paused, "play-pause", "Paused").status == "Playing"
    assert cards.expected(paused, "play-pause", "Playing") == paused  # it has reported: shown as it is
    assert cards.expected(SONG, "next", "Playing") == SONG
    assert cards.expected(SONG, "play-pause", None) == SONG


# --- players --------------------------------------------------------------------------------------------------------


class Session:
    """A session bus with MPRIS players: {well-known name: (unique name, properties)}."""

    def __init__(self, players: dict[str, tuple[str, dict[str, object]]], *, broken: bool = False) -> None:
        self.players, self.broken = players, broken
        self.sent: list[tuple[str, str]] = []
        self.listener: Callable[..., None] | None = None

    def signal_subscribe(self, *args: object) -> int:
        callback = args[6]
        assert callable(callback)
        self.listener = callback
        return 1

    def call_sync(
        self, name: str, _path: str, interface: str, method: str, params: GLib.Variant | None, *_r: object
    ) -> GLib.Variant:
        if method == "ListNames":
            if self.broken:
                msg = "no bus"
                raise GLib.Error(msg)
            return GLib.Variant("(as)", (["org.freedesktop.DBus", ":1.1", *self.players],))
        if method == "GetNameOwner":
            assert params is not None
            return GLib.Variant("(s)", (self.players[params.unpack()[0]][0],))
        if interface == "org.freedesktop.DBus.Properties":
            assert params is not None
            _iface, prop = params.unpack()
            value = self.players[name][1].get(prop)
            if value is None:
                msg = "no such property"
                raise GLib.Error(msg)
            return GLib.Variant("(v)", (value,))
        if self.players[name][1].get("refuses"):
            msg = "refused"
            raise GLib.Error(msg)
        self.sent.append((name, method))
        return GLib.Variant("()", ())


def playing(status: str) -> dict[str, object]:
    return {"PlaybackStatus": GLib.Variant("s", status)}


def test_the_playing_player_is_chosen_and_the_proxy_never() -> None:
    bus = Session(
        {
            "org.mpris.MediaPlayer2.a": (":1.2", playing("Paused")),
            "org.mpris.MediaPlayer2.b": (":1.3", playing("Playing")),
            "org.mpris.MediaPlayer2.playerctld": (":1.4", playing("Playing")),
        }
    )
    players = Players(bus)  # type: ignore[arg-type]
    assert players.names() == ["org.mpris.MediaPlayer2.a", "org.mpris.MediaPlayer2.b"]
    assert players.current() == "org.mpris.MediaPlayer2.b"
    assert players.control("play-pause") == ("org.mpris.MediaPlayer2.b", "Playing")
    assert bus.sent == [("org.mpris.MediaPlayer2.b", "PlayPause")]


def test_without_one_playing_the_last_to_report_is_chosen_then_the_first() -> None:
    bus = Session(
        {
            "org.mpris.MediaPlayer2.a": (":1.2", playing("Paused")),
            "org.mpris.MediaPlayer2.b": (":1.3", playing("Stopped")),
        }
    )
    players = Players(bus)  # type: ignore[arg-type]
    assert players.current() == "org.mpris.MediaPlayer2.a"
    heard: list[str] = []
    players.follow(heard.append)
    assert bus.listener is not None
    changed = GLib.Variant("(sa{sv}as)", ("org.mpris.MediaPlayer2.Player", {"Metadata": GLib.Variant("s", "x")}, []))
    bus.listener(
        bus, ":1.3", "/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties", "PropertiesChanged", changed
    )
    assert heard == [":1.3"]
    assert players.current() == "org.mpris.MediaPlayer2.b"
    volume = GLib.Variant("(sa{sv}as)", ("org.mpris.MediaPlayer2.Player", {"Volume": GLib.Variant("d", 1.0)}, []))
    bus.listener(bus, ":1.2", "/org/mpris/MediaPlayer2", "org.freedesktop.DBus.Properties", "PropertiesChanged", volume)
    assert heard == [":1.3"], "only a new state or track counts as a change"


def test_a_players_state_and_its_fallbacks() -> None:
    metadata = GLib.Variant(
        "a{sv}", {"xesam:title": GLib.Variant("s", "Song"), "xesam:artist": GLib.Variant("as", ["A", "B"])}
    )
    bus = Session(
        {
            "org.mpris.MediaPlayer2.spotify": (
                ":1.2",
                {
                    "PlaybackStatus": GLib.Variant("s", "Paused"),
                    "Metadata": metadata,
                    "Identity": GLib.Variant("s", "S"),
                },
            ),
            "org.mpris.MediaPlayer2.firefox.instance_1": (":1.3", {}),
        }
    )
    players = Players(bus)  # type: ignore[arg-type]
    assert players.state("org.mpris.MediaPlayer2.spotify") == cards.MediaState("Paused", "Song", "A, B", "S")
    assert players.state("org.mpris.MediaPlayer2.firefox.instance_1") == cards.MediaState("Stopped", "", "", "firefox")


def test_no_player_a_refusing_player_and_a_broken_bus() -> None:
    assert Players(Session({})).control("next") == (None, None)  # type: ignore[arg-type]
    refusing = Session({"org.mpris.MediaPlayer2.a": (":1.2", {**playing("Playing"), "refuses": True})})
    assert Players(refusing).control("next") == ("org.mpris.MediaPlayer2.a", "Playing")  # type: ignore[arg-type]
    with pytest.raises(PlayerError, match="did not list its players: no bus"):
        Players(Session({}, broken=True)).current()  # type: ignore[arg-type]
    with pytest.raises(PlayerError, match="unknown media key 'stop'"):
        Players(Session({})).control("stop")  # type: ignore[arg-type]


# --- without the warm host ------------------------------------------------------------------------------------------


def test_without_the_host_the_lights_still_change(tmp_path: Path) -> None:
    light(tmp_path / "backlight", "acpi_video0", 40, 80)
    light(tmp_path / "leds", "apple::kbd_backlight", 256, 512)
    lights = actions.Lights(
        actions.Light(Backlight("backlight", tmp_path / "backlight", bus=Logind(tmp_path / "backlight")), 5, 2),  # type: ignore[arg-type]
        actions.Light(Backlight("leds", tmp_path / "leds", "kbd", bus=Logind(tmp_path / "leds")), 10, 0),  # type: ignore[arg-type]
    )
    actions.without_host("brightness-down", lights)
    actions.without_host("kbd-up", lights)
    assert lights.screen.percent() == 45  # 36 of 80
    assert lights.keyboard.percent() == 60  # 307 of 512
    for action in keys.SHOW:
        actions.without_host(action, lights)  # nothing to show without the host, and nothing changes
    assert (lights.screen.percent(), lights.keyboard.percent()) == (45, 60)
    with pytest.raises(ValueError, match="unknown action 'eject'"):
        actions.without_host("eject", lights)


def test_without_the_host_the_media_keys_still_work() -> None:
    bus = Session({"org.mpris.MediaPlayer2.a": (":1.2", playing("Playing"))})
    actions.without_host("media-next", players=Players(bus))  # type: ignore[arg-type]
    actions.without_host("media-previous", players=Players(bus))  # type: ignore[arg-type]
    assert bus.sent == [("org.mpris.MediaPlayer2.a", "Next"), ("org.mpris.MediaPlayer2.a", "Previous")]
    with pytest.raises(PlayerError, match="no media player is running"):
        actions.without_host("media-play-pause", players=Players(Session({})))  # type: ignore[arg-type]


# --- the command ----------------------------------------------------------------------------------------------------


def serve_once(path: Path, reply: Callable[[ipc.Request], bytes], seen: list[ipc.Request]) -> threading.Thread:
    """A warm host that answers one request."""
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(str(path))
    server.listen(1)

    def answer() -> None:
        with server:
            conn, _ = server.accept()
            with conn:
                request = ipc.parse_request(ipc.receive(conn))
                seen.append(request)
                conn.sendall(reply(request))

    thread = threading.Thread(target=answer)
    thread.start()
    return thread


def test_the_command_hands_the_key_to_the_running_host(xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch) -> None:
    made: list[str] = []
    monkeypatch.setattr(actions, "without_host", made.append)
    seen: list[ipc.Request] = []
    thread = serve_once(xdg_env.socket("warm"), lambda _r: ipc.reply_ok({"card": "volume"}), seen)
    assert cli.main(["osd", "volume-up"]) == cli.EXIT_OK
    thread.join()
    assert [request.cmd for request in seen] == ["osd"]
    assert seen[0].args["action"] == "volume-up"
    started = seen[0].args["started"]  # the key press, for the host's key-to-screen measurement
    assert isinstance(started, float)
    # this process's start on the boot clock: field 22 of /proc/self/stat, in clock ticks (the suite may have run
    # for half an hour before this test: "a moment ago" is not this process's start)
    ticks = int(Path("/proc/self/stat").read_text(encoding="ascii").rsplit(")", 1)[1].split()[19])
    assert started == ticks / os.sysconf("SC_CLK_TCK"), "this process's start, on the boot clock"
    assert started <= time.clock_gettime(time.CLOCK_BOOTTIME)
    assert made == [], "the host made the change: the command must not make it again"


def test_a_failure_in_the_host_is_reported_and_not_made_again(
    xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    made: list[str] = []
    monkeypatch.setattr(actions, "without_host", made.append)
    thread = serve_once(xdg_env.socket("warm"), lambda _r: ipc.reply_error("osd: this light cannot be adjusted"), [])
    assert cli.main(["osd", "kbd-up"]) == cli.EXIT_FAILED
    thread.join()
    assert "osd: this light cannot be adjusted" in capsys.readouterr().err
    assert made == []


@pytest.mark.usefixtures("xdg_env")
def test_without_the_host_the_command_makes_the_change_itself(monkeypatch: pytest.MonkeyPatch) -> None:
    made: list[str] = []
    monkeypatch.setattr(actions, "without_host", made.append)
    assert cli.main(["osd", "mute"]) == cli.EXIT_OK
    assert made == ["mute"]


def test_a_stale_socket_counts_as_no_host(xdg_env: paths.XdgDirs, monkeypatch: pytest.MonkeyPatch) -> None:
    made: list[str] = []
    monkeypatch.setattr(actions, "without_host", made.append)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as dead:
        dead.bind(str(xdg_env.socket("warm")))  # bound, never listening: connecting is refused
        assert cli.main(["osd", "media-next"]) == cli.EXIT_OK
    assert made == ["media-next"]


@pytest.mark.usefixtures("xdg_env")
def test_a_change_that_cannot_be_made_without_the_host_is_reported(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    def refuse(_action: str) -> None:
        msg = "no media player is running"
        raise PlayerError(msg)

    monkeypatch.setattr(actions, "without_host", refuse)
    assert cli.main(["osd", "media-play-pause"]) == cli.EXIT_FAILED
    assert "neodesk: osd media-play-pause: no media player is running" in capsys.readouterr().err


def test_an_unknown_action_is_refused_before_anything_is_done() -> None:
    with pytest.raises(SystemExit) as caught:
        cli.main(["osd", "eject"])
    assert caught.value.code == 2
