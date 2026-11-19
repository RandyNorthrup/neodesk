"""AC-LAUNCH-4: things open in their own systemd scope with the desktop's defaults."""

from collections.abc import Sequence

from neodesk import launching


class Recorder:
    def __init__(self) -> None:
        self.calls: list[list[str]] = []

    def __call__(self, argv: Sequence[str]) -> None:
        self.calls.append(list(argv))


def test_apps_and_targets_use_gio() -> None:
    run = Recorder()
    launching.launch_app("/usr/share/applications/org.gnome.Calculator.desktop", run)
    launching.open_target("/home/u/notes.md", run)
    launching.open_target("https://example.org", run)
    assert run.calls == [
        ["gio", "launch", "/usr/share/applications/org.gnome.Calculator.desktop"],
        ["gio", "open", "/home/u/notes.md"],
        ["gio", "open", "https://example.org"],
    ]


def test_spawn_wraps_in_a_user_scope(monkeypatch: object) -> None:
    import subprocess  # noqa: PLC0415

    seen: list[list[str]] = []

    class FakePopen:
        def __init__(self, argv: list[str], **_kwargs: object) -> None:
            seen.append(argv)

    monkeypatch.setattr(subprocess, "Popen", FakePopen)  # type: ignore[attr-defined]
    launching.spawn(["gio", "open", "x; rm -rf ~"])
    assert seen == [[*launching.SYSTEMD_RUN, "gio", "open", "x; rm -rf ~"]], "typed text stays one argument"


def test_reveal_falls_back_to_opening_the_folder_without_a_file_manager(monkeypatch: object) -> None:
    from gi.repository import Gio, GLib  # noqa: PLC0415

    def no_bus(*_args: object) -> object:
        msg = "no session bus"
        raise GLib.Error(msg)

    monkeypatch.setattr(Gio, "bus_get_sync", no_bus)  # type: ignore[attr-defined]
    run = Recorder()
    launching.reveal("/home/u/Documents/report.pdf", run)
    assert run.calls == [["gio", "open", "/home/u/Documents"]]
