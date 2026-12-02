"""AC-LAUNCH-4: things open in their own systemd scope with the desktop's defaults."""

import os
from collections.abc import Sequence
from pathlib import Path

from neodesk import launching
from tests.integration.bar_native import spin


def zombies() -> list[str]:
    """This process's children that ended but were never collected."""
    found = []
    for status in Path("/proc").glob("[0-9]*/status"):
        try:
            fields = dict(
                line.split(":\t", 1) for line in status.read_text(encoding="utf-8").splitlines() if ":\t" in line
            )
        except OSError:
            continue
        if fields.get("PPid", "").strip() == str(os.getpid()) and fields.get("State", "").startswith("Z"):
            found.append(status.parent.name)
    return found


class Recorder:
    def __init__(self) -> None:
        self.calls: list[list[str]] = []

    def __call__(self, argv: Sequence[str]) -> None:
        self.calls.append(list(argv))


def test_apps_and_targets_use_gio() -> None:
    run = Recorder()
    launching.launch_app("/usr/share/applications/org.gnome.Calculator.desktop", run)
    launching.launch_app("/usr/share/applications/gimp.desktop", run, files=["/home/u/a b.png"])
    launching.open_target("/home/u/notes.md", run)
    launching.open_target("https://example.org", run)
    assert run.calls == [
        ["gio", "launch", "/usr/share/applications/org.gnome.Calculator.desktop"],
        ["gio", "launch", "/usr/share/applications/gimp.desktop", "/home/u/a b.png"],  # the file is one argument
        ["gio", "open", "/home/u/notes.md"],
        ["gio", "open", "https://example.org"],
    ]


def test_spawn_wraps_in_a_user_scope_and_leaves_no_zombie(fake_systemd_run: Path, tmp_path: Path) -> None:
    out = tmp_path / "ran"
    earlier = set(zombies())  # what this long-running test process collected late for earlier tests is theirs
    launching.spawn(["sh", "-c", f"echo ran > {out}"])
    assert spin(lambda: out.is_file() and not set(zombies()) - earlier)
    recorded = fake_systemd_run.read_text(encoding="utf-8").split("\0")
    assert recorded[: len(launching.SYSTEMD_RUN) - 1] == list(launching.SYSTEMD_RUN[1:])
    assert recorded[len(launching.SYSTEMD_RUN) - 1 :][:2] == ["sh", "-c"]  # typed text stays one argument


def test_spawn_passes_the_given_environment(fake_systemd_run: Path, tmp_path: Path) -> None:
    out = tmp_path / "env"
    launching.spawn(["sh", "-c", f'echo "$ONLY" > {out}'], {"ONLY": "this", "PATH": os.environ["PATH"]})
    assert spin(lambda: out.is_file() and out.read_text(encoding="utf-8") == "this\n")
    assert fake_systemd_run.is_file()


def test_reveal_falls_back_to_opening_the_folder_without_a_file_manager(monkeypatch: object) -> None:
    from gi.repository import Gio, GLib  # noqa: PLC0415

    def no_bus(*_args: object) -> object:
        msg = "no session bus"
        raise GLib.Error(msg)

    monkeypatch.setattr(Gio, "bus_get_sync", no_bus)  # type: ignore[attr-defined]
    run = Recorder()
    launching.reveal("/home/u/Documents/report.pdf", run)
    assert run.calls == [["gio", "open", "/home/u/Documents"]]
