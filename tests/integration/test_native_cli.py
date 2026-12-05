"""The native `neodesk` command answers exactly as the Python command does (crates/neodesk).

Both run on the same inputs, and their output, messages and exit codes must be the same; the requests the native
command sends must be the ones the Python command sends (with the key press's start time, which both add).
"""

import os
import re
import subprocess
import sys
import threading
from pathlib import Path

import pytest

from neodesk import config, ipc, paths
from tests.integration.indexer_scenario import CARGO, ROOT, Service, native_dir

pytestmark = pytest.mark.skipif(CARGO is None, reason="the Rust toolchain builds the native command")
SCAN_TIME = re.compile(r"'last_scan_s': [0-9.e-]+")


@pytest.fixture(scope="module")
def native() -> Path:
    return native_dir() / "neodesk"


def both(native: Path, args: list[str], env: dict[str, str]) -> tuple[subprocess.CompletedProcess[str], ...]:
    python = [sys.executable, "-m", "neodesk"]
    environment = os.environ | env | {"PYTHONPATH": str(ROOT / "src")}
    return tuple(
        subprocess.run([*command, *args], env=environment, capture_output=True, text=True, timeout=60, check=False)  # noqa: S603
        for command in ([str(native)], python)
    )


def same(native: Path, args: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    ours, reference = both(native, args, env)
    assert (ours.returncode, ours.stdout, ours.stderr) == (reference.returncode, reference.stdout, reference.stderr)
    return ours


def environment(xdg: paths.XdgDirs) -> dict[str, str]:
    return {
        "HOME": str(xdg.home),
        "XDG_CONFIG_HOME": str(xdg.config_home),
        "XDG_STATE_HOME": str(xdg.state_home),
        "XDG_CACHE_HOME": str(xdg.cache_home),
        "XDG_DATA_HOME": str(xdg.data_home),
        "XDG_RUNTIME_DIR": str(xdg.runtime_dir),
    }


def test_version_and_config_commands_match(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    same(native, ["--version"], env)
    same(native, ["config", "path"], env)
    assert same(native, ["config", "show"], env).stdout.startswith("appearance.theme = 'rose-gold'\n")
    same(native, ["config", "check"], env)
    xdg_env.config_file.write_text("[dock]\nmagnification = 3\n", encoding="utf-8")
    assert (
        "dock.magnification: expected a value from 1.0 to 2.0, got 3" in same(native, ["config", "check"], env).stderr
    )
    xdg_env.config_file.write_text("[nope]\n", encoding="utf-8")
    same(native, ["config", "show"], env)


def test_a_blur_below_the_minimum_is_read_as_it_but_does_not_check_out(native: Path, xdg_env: paths.XdgDirs) -> None:
    """glass_blur's minimum was raised (glass is always frosted): ``show`` reads 0 as it, ``check`` refuses 0."""
    env = environment(xdg_env)
    xdg_env.config_file.parent.mkdir(parents=True, exist_ok=True)
    xdg_env.config_file.write_text("[appearance]\nglass_blur = 0\n", encoding="utf-8")
    where = f"{xdg_env.config_file}:2: appearance.glass_blur"
    checked = same(native, ["config", "check"], env)
    assert checked.returncode == 1
    assert checked.stderr == f"neodesk: {where}: expected a value from {config.GLASS_BLUR_MIN} to 48, got 0\n"
    shown = same(native, ["config", "show"], env)
    assert shown.returncode == 0
    assert f"appearance.glass_blur = {config.GLASS_BLUR_MIN}\n" in shown.stdout
    assert shown.stderr == f"{where}: 0 is below the minimum; {config.GLASS_BLUR_MIN} is used\n"


def test_without_a_host_the_messages_and_codes_match(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    for args in (["ping"], ["stats"], ["dock", "toggle"], ["launcher", "calc"], ["apps"], ["power-menu"]):
        same(native, args, env)


def test_help_is_served_natively_without_python(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = os.environ | environment(xdg_env) | {"PYTHONPATH": ""}
    top = subprocess.run([str(native), "--help"], env=env, capture_output=True, text=True, timeout=30, check=False)  # noqa: S603
    assert top.returncode == 0
    assert "NeoDesk" in top.stdout
    for cmd in ("store", "explorer", "notes", "calculator", "setup", "snap", "indexer"):
        assert cmd in top.stdout
        sub = subprocess.run(  # noqa: S603
            [str(native), cmd, "--help"], env=env, capture_output=True, text=True, timeout=30, check=False
        )
        assert sub.returncode == 0
        assert f"neodesk {cmd}" in sub.stdout


def test_what_is_not_native_is_handed_to_the_python_command(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    for args in (["dock", "fly"], ["osd", "eject"], ["theme", "list"], ["switcher", "--view", "wall"]):
        same(native, args, env)


def serve(socket: Path, count: int) -> tuple[threading.Thread, list[ipc.Request]]:
    seen: list[ipc.Request] = []
    ready = threading.Event()

    def run() -> None:
        with ipc.listening(socket) as server:
            ready.set()
            for _ in range(count):
                conn, _ = server.accept()
                with conn:
                    raw = ipc.receive(conn)
                    seen.append(ipc.parse_request(raw))
                    conn.sendall(ipc.reply_ok({"open": True}))

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    ready.wait(5)
    return thread, seen


@pytest.mark.parametrize(
    "args",
    [
        ["dock", "toggle"],
        ["dock", "wake"],
        ["apps"],
        ["power-menu"],
        ["settings"],
        ["settings", "network"],
        ["launcher"],
        ["launcher", "open", "the", "pod", "bay"],
        ["switcher"],
        ["switcher", "--view", "list", "--preview", "2.5"],
        ["osd", "volume-up"],
    ],
)
def test_each_keys_request_is_the_python_commands(native: Path, xdg_env: paths.XdgDirs, args: list[str]) -> None:
    env = environment(xdg_env)
    assert xdg_env.runtime_dir is not None
    socket = xdg_env.socket(ipc.WARM_SOCKET)
    requests = []
    for command in ([str(native)], [sys.executable, "-m", "neodesk"]):
        thread, seen = serve(socket, 1)
        done = subprocess.run(  # noqa: S603
            [*command, *args],
            env=os.environ | env | {"PYTHONPATH": str(ROOT / "src")},
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        thread.join(5)
        assert done.returncode == 0, done.stderr
        assert len(seen) == 1
        requests.append(seen[0])
    ours, reference = requests
    assert ours.cmd == reference.cmd
    started_ours, started_reference = ours.args.pop("started"), reference.args.pop("started")
    assert isinstance(started_ours, float)
    assert isinstance(started_reference, float)
    assert ours.args == reference.args


def run_native(native: Path, args: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    environment = os.environ | env | {"PYTHONPATH": str(ROOT / "src")}
    return subprocess.run(  # noqa: S603
        [str(native), *args], env=environment, capture_output=True, text=True, timeout=60, check=False
    )


def test_the_indexer_commands_match_without_a_service(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    assert same(native, ["indexer", "status"], env).returncode == 3
    same(native, ["indexer", "rebuild"], env)
    missing = run_native(native, ["indexer", "search", "tax"], env)
    assert (missing.returncode, missing.stderr) == (3, "neodesk: the file index is missing\n")
    assert run_native(native, ["indexer", "search"], env).returncode == 0, "no words: nothing to look for"
    for args in (["indexer"], ["indexer", "nope"], ["indexer", "search", "-x"]):
        same(native, args, env)


def test_the_indexer_commands_match_with_a_service(native: Path, xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    env = environment(xdg_env)
    for rel in ("Documents/tax-return-2026.pdf", "Documents/old tax/notes.txt", "Taxes", "Résumé tax.odt"):
        path = xdg_env.home / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if "." in rel:
            path.write_text("x")
        else:
            path.mkdir()
    with Service("native", xdg_env, tmp_path / "indexer.log"):
        searched = run_native(native, ["indexer", "search", "tax"], env)
        assert searched.returncode == 0
        assert searched.stdout.count("\n") == 4, searched.stdout
        narrowed = run_native(native, ["indexer", "search", "TAX", "old"], env)
        assert narrowed.returncode == 0
        assert narrowed.stdout.count("\n") == 1, narrowed.stdout
        ours, reference = both(native, ["indexer", "status"], env)
        assert (ours.returncode, ours.stderr) == (reference.returncode, reference.stderr) == (0, "")
        assert SCAN_TIME.sub("", ours.stdout) == SCAN_TIME.sub("", reference.stdout)
        assert ours.stdout.startswith("{'files': 3, 'folders': 3, 'watched': 4, 'last_scan_s': ")
        assert same(native, ["indexer", "rebuild"], env).stdout == "rebuilding\n"
        config.write(config.DEFAULT, xdg_env.config_file)
        xdg_env.config_file.write_text("[search]\nindexed_folders = ['Music']\n", encoding="utf-8")
        refused = same(native, ["indexer", "rebuild"], env)
        assert (refused.returncode, refused.stderr) == (
            1,
            "neodesk: rebuild: folder 'Music' must be absolute or start with ~\n",
        )


def test_the_bar_says_the_same_before_it_starts(native: Path, xdg_env: paths.XdgDirs) -> None:
    """`neodesk bar` runs the native bar (neodesk-bar), which refuses to start just as the Python bar does."""
    env = environment(xdg_env) | {"WAYLAND_DISPLAY": "nowhere"}  # neither may reach a display: both stop before
    xdg_env.config_file.parent.mkdir(parents=True, exist_ok=True)
    xdg_env.config_file.write_text("[bar]\nenabled = false\n", encoding="utf-8")
    assert "the bar is off" in same(native, ["bar"], env).stdout
    xdg_env.config_file.write_text("[bar]\nenabled = 'yes'\n", encoding="utf-8")
    assert same(native, ["bar"], env).returncode != 0
