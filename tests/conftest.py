"""Shared fixtures, and the private session every test runs in (``tests/sandbox.py``).

The session is entered here, when pytest loads this file and before any test module is imported, so no test, fixture
or helper process can run with the owner's home, runtime folder, buses or display. After every test, anything it left
running is killed and the test fails; so does a test that changed the owner's accessibility bus, NeoDesk sockets or
NeoDesk folders. The run as a whole is checked the same way.
"""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import TYPE_CHECKING

from tests import sandbox, shards

sandbox.enter()

import pytest  # noqa: E402 - the session is entered before anything else is loaded

from neodesk import paths  # noqa: E402

if TYPE_CHECKING:
    from collections.abc import Iterator

SOCKET_ROOT = sandbox.SOCKET_ROOT


@pytest.fixture
def xdg_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[paths.XdgDirs]:
    """HOME and every XDG variable pointing into a fresh temporary tree."""
    home = tmp_path / "home"
    home.mkdir()
    runtime = Path(tempfile.mkdtemp(prefix="nd-run-", dir=SOCKET_ROOT))
    monkeypatch.setenv("HOME", str(home))
    for var in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_DATA_HOME"):
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    yield paths.resolve()
    shutil.rmtree(runtime, ignore_errors=True)


@pytest.fixture
def socket_dir() -> Iterator[Path]:
    """A private folder with a short path, for programs that put sockets in TMPDIR or XDG_RUNTIME_DIR."""
    folder = Path(tempfile.mkdtemp(prefix="nd-run-", dir=SOCKET_ROOT))
    yield folder
    shutil.rmtree(folder, ignore_errors=True)


# Tools that change the running desktop. Tests use fakes for them; a test that reaches the real one would change
# the developer's own session (it happened: the icon and GTK themes were switched by a test whose fake runner
# was never used). Each is shadowed by a stub that fails loudly instead.
DESKTOP_TOOLS = (
    "gsettings",
    "dconf",
    "makoctl",
    "hyprctl",
    "systemctl",
    "systemd-run",
    "loginctl",
    "wpctl",
    "pactl",
    "nmcli",
    "brightnessctl",
    "rfkill",
    "notify-send",
    "swaymsg",
    "powerprofilesctl",
    "timedatectl",
    "localectl",
    "xdg-open",
)
GUARD_EXIT = 97


@pytest.fixture(autouse=True)
def _never_touch_the_real_desktop(
    tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch
) -> Iterator[None]:
    """Stubs in front of every desktop-changing tool; afterwards, nothing left running and the real session as it was.

    Set up before the test's other fixtures and torn down after them, so what it sees after the test is what the
    test and its fixtures left.
    """
    stubs = tmp_path_factory.getbasetemp() / "desktop-tool-stubs"
    if not stubs.is_dir():
        stubs.mkdir()
        for tool in DESKTOP_TOOLS:
            stub = stubs / tool
            stub.write_text(
                f'#!/bin/sh\necho "test tried to run the real {tool} $*" >&2\nexit {GUARD_EXIT}\n', encoding="utf-8"
            )
            stub.chmod(0o755)
    monkeypatch.setenv("PATH", f"{stubs}{os.pathsep}{os.environ.get('PATH', '')}")
    running = {proc.key for proc in sandbox.tracked().values()}
    session = sandbox.real_session_state()
    yield
    sandbox.reset_dbusmock()
    problems = []
    if leaked := sandbox.leftovers(running):
        problems.append(f"the test left processes running (killed now):\n{sandbox.describe_leaks(leaked)}")
    if changes := sandbox.session_changes(session, sandbox.real_session_state()):
        problems.append("the owner's real session changed during the test:\n" + "\n".join(changes))
    if problems:
        pytest.fail("\n".join(problems), pytrace=False)


_SESSION_START = pytest.StashKey[tuple[set[tuple[int, int]], dict[str, tuple[int, int]]]]()


def pytest_sessionstart(session: pytest.Session) -> None:
    """Note what runs and the owner's session as the run starts; kill what earlier killed runs left behind."""
    if stale := sandbox.orphans_of_dead_runs():
        report = sandbox.describe_leaks(proc.describe() for proc in stale)
        reporter = session.config.pluginmanager.get_plugin("terminalreporter")
        if reporter is not None:
            reporter.write_line(f"killed processes that earlier, killed test runs left behind:\n{report}", yellow=True)
        sandbox.kill(stale)
    running = {proc.key for proc in sandbox.tracked().values()}
    session.stash[_SESSION_START] = (running, sandbox.real_session_state())


def pytest_sessionfinish(session: pytest.Session) -> None:
    """Fail the run if anything it started is still running, the owner's session changed or (asked) a test skipped."""
    if _SESSION_START not in session.stash:
        return
    running, state = session.stash[_SESSION_START]
    sandbox.reset_dbusmock()
    problems = []
    if leaked := sandbox.leftovers(running):
        problems.append(f"processes outlived the test run (killed now):\n{sandbox.describe_leaks(leaked)}")
    if changes := sandbox.session_changes(state, sandbox.real_session_state()):
        problems.append("the owner's real session changed during the run:\n" + "\n".join(changes))
    reporter = session.config.pluginmanager.get_plugin("terminalreporter")
    if (
        session.config.getoption("--forbid-skips")
        and reporter is not None
        and (skipped := reporter.stats.get("skipped"))
    ):
        problems.append(
            "tests were skipped, and a skipped test is not a passing one (AGENTS.md): install what they need\n"
            + "\n".join(
                f"{report.nodeid}: {report.longrepr[-1] if isinstance(report.longrepr, tuple) else ''}"
                for report in skipped
            )
        )
    if problems:
        if reporter is not None:
            reporter.write_sep("=", "test session guard", red=True)
            reporter.write_line("\n".join(problems))
        session.exitstatus = pytest.ExitCode.TESTS_FAILED


ROOT = Path(__file__).resolve().parents[1]
BUILD_TIMEOUT_S = 1800


@pytest.fixture(scope="session")
def native_built() -> None:
    """``cargo build`` of the native desktop process, the command and the test input (up to date: seconds)."""
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "neodesk", "-p", "neodesk-shell", "--bins", "--examples"],  # noqa: S607
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


def pytest_addoption(parser: pytest.Parser) -> None:
    """``--shard K/N``: one of CI's parallel test jobs (``tests/shards.py``); ``--forbid-skips``: a skip fails."""
    parser.addoption(
        "--shard",
        default=None,
        metavar="K/N",
        help="run only shard K of N: whole test files, balanced by their measured time (tests/shards.py)",
    )
    parser.addoption(
        "--forbid-skips",
        action="store_true",
        help="fail the run if any test was skipped (the gates: a test whose tool is missing has not passed)",
    )


def pytest_collection_modifyitems(config: pytest.Config, items: list[pytest.Item]) -> None:
    """With ``--shard K/N``, keep only the tests of the files in shard K (the others are deselected)."""
    option = config.getoption("--shard")
    if option is None:
        return
    try:
        index, count = shards.parse(option)
    except ValueError as error:
        raise pytest.UsageError(str(error)) from error

    def file(item: pytest.Item) -> str:
        return item.path.relative_to(ROOT).as_posix()

    mine = shards.assign({file(item) for item in items}, count, shards.measured())[index - 1]
    kept = [item for item in items if file(item) in mine]
    if dropped := [item for item in items if file(item) not in mine]:
        config.hook.pytest_deselected(items=dropped)
    items[:] = kept
