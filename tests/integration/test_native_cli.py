# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native `neodesk` command contract: CLI subcommands, exit codes, IPC frames, indexer, and bar (crates/neodesk)."""

import os
import re
import subprocess
import threading
from pathlib import Path

import pytest

from tests.integration.indexer_scenario import CARGO, Service, native_dir
from tests.neodesk import ipc, paths
from tests.neodesk.config_write import write_config

pytestmark = pytest.mark.skipif(CARGO is None, reason="the Rust toolchain builds the native command")
SCAN_TIME = re.compile(r"'last_scan_s': [0-9.e-]+")


@pytest.fixture(scope="module")
def native() -> Path:
    return native_dir() / "neodesk"


def environment(xdg: paths.XdgDirs) -> dict[str, str]:
    return {
        "HOME": str(xdg.home),
        "XDG_CONFIG_HOME": str(xdg.config_home),
        "XDG_STATE_HOME": str(xdg.state_home),
        "XDG_CACHE_HOME": str(xdg.cache_home),
        "XDG_DATA_HOME": str(xdg.data_home),
        "XDG_RUNTIME_DIR": str(xdg.runtime_dir),
    }


def run_native(native: Path, args: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    environment_vars = os.environ | env | {"PYTHONPATH": ""}
    return subprocess.run(  # noqa: S603
        [str(native), *args], env=environment_vars, capture_output=True, text=True, timeout=60, check=False
    )


def test_version_and_config_commands(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    version = run_native(native, ["--version"], env)
    assert (version.returncode, version.stderr) == (0, "")
    assert version.stdout.startswith("neodesk ")

    config_path = run_native(native, ["config", "path"], env)
    assert (config_path.returncode, config_path.stdout, config_path.stderr) == (0, f"{xdg_env.config_file}\n", "")

    shown = run_native(native, ["config", "show"], env)
    assert shown.returncode == 0
    assert shown.stdout.startswith("appearance.theme = 'slate'\n")

    checked = run_native(native, ["config", "check"], env)
    assert (checked.returncode, checked.stdout, checked.stderr) == (0, "", "")

    xdg_env.config_file.parent.mkdir(parents=True, exist_ok=True)
    xdg_env.config_file.write_text("[dock]\nmagnification = 3\n", encoding="utf-8")
    bad = run_native(native, ["config", "check"], env)
    assert bad.returncode == 1
    assert "dock.magnification: expected a value from 1.0 to 2.0, got 3" in bad.stderr

    xdg_env.config_file.write_text("[nope]\n", encoding="utf-8")
    unknown_section = run_native(native, ["config", "show"], env)
    assert unknown_section.returncode == 1
    assert "unknown section" in unknown_section.stderr


def test_a_blur_below_the_minimum_is_read_as_it_but_does_not_check_out(native: Path, xdg_env: paths.XdgDirs) -> None:
    """glass_blur's minimum was raised (glass is always frosted): ``show`` reads 0 as it, ``check`` refuses 0."""
    env = environment(xdg_env)
    xdg_env.config_file.parent.mkdir(parents=True, exist_ok=True)
    xdg_env.config_file.write_text("[appearance]\nglass_blur = 0\n", encoding="utf-8")
    where = f"{xdg_env.config_file}:2: appearance.glass_blur"
    checked = run_native(native, ["config", "check"], env)
    assert checked.returncode == 1
    assert checked.stderr == f"neodesk: {where}: expected a value from {10} to 48, got 0\n"
    shown = run_native(native, ["config", "show"], env)
    assert shown.returncode == 0
    assert f"appearance.glass_blur = {10}\n" in shown.stdout
    assert shown.stderr == f"{where}: 0 is below the minimum; {10} is used\n"


def test_without_a_host_the_messages_and_codes_match(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    for args in (
        ["ping"],
        ["stats"],
        ["dock", "toggle"],
        ["launcher", "calc"],
        ["apps"],
        ["power-menu"],
        ["power-button"],
        ["power-button", "--locked"],
    ):
        res = run_native(native, args, env)
        assert res.returncode == 3, (args, res.returncode, res.stderr)
        assert "not running" in res.stderr, (args, res.stderr)


def test_help_is_served_natively_without_python(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    top = run_native(native, ["--help"], env)
    assert top.returncode == 0
    assert "NeoDesk" in top.stdout
    for cmd in ("store", "explorer", "notes", "calculator", "setup", "snap", "indexer"):
        assert cmd in top.stdout
        sub = run_native(native, [cmd, "--help"], env)
        assert sub.returncode == 0
        assert f"neodesk {cmd}" in sub.stdout


def test_invalid_arguments_are_rejected_and_theme_list_runs_natively(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    themes = run_native(native, ["theme", "list"], env)
    assert themes.returncode == 0
    assert "rose-gold" in themes.stdout
    assert "slate" in themes.stdout
    for args in (["dock", "fly"], ["osd", "eject"], ["switcher", "--view", "wall"]):
        bad = run_native(native, args, env)
        assert bad.returncode == 2, (args, bad.returncode, bad.stderr)
        assert "unrecognized command or arguments" in bad.stderr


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
    ("args", "expected_cmd", "expected_args"),
    [
        (["dock", "toggle"], "dock", {"action": "toggle"}),
        (["dock", "wake"], "dock", {"action": "wake"}),
        (["apps"], "all-apps", {}),
        (["power-menu"], "power-menu", {}),
        (["power-button"], "power-button", {}),
        (["power-button", "--locked"], "power-button", {"locked": True}),
        (["settings"], "settings", {"page": ""}),
        (["settings", "network"], "settings", {"page": "network"}),
        (["launcher"], "launcher", {"query": ""}),
        (["launcher", "open", "the", "pod", "bay"], "launcher", {"query": "open the pod bay"}),
        (["switcher"], "switcher", {"view": ""}),
        (["switcher", "--view", "list", "--preview", "2.5"], "switcher", {"view": "list", "preview": 2.5}),
        (["osd", "volume-up"], "osd", {"action": "volume-up"}),
    ],
)
def test_each_keys_request_reaches_the_warm_socket(
    native: Path,
    xdg_env: paths.XdgDirs,
    args: list[str],
    expected_cmd: str,
    expected_args: dict[str, object],
) -> None:
    env = environment(xdg_env)
    assert xdg_env.runtime_dir is not None
    socket = xdg_env.socket(ipc.WARM_SOCKET)
    thread, seen = serve(socket, 1)
    done = run_native(native, args, env)
    thread.join(5)
    assert done.returncode == 0, done.stderr
    assert len(seen) == 1
    req = seen[0]
    assert req.cmd == expected_cmd
    started = req.args.pop("started")
    assert isinstance(started, float)
    assert req.args == expected_args


def test_the_indexer_commands_without_a_service(native: Path, xdg_env: paths.XdgDirs) -> None:
    env = environment(xdg_env)
    assert run_native(native, ["indexer", "status"], env).returncode == 3
    assert run_native(native, ["indexer", "rebuild"], env).returncode == 3
    missing = run_native(native, ["indexer", "search", "tax"], env)
    assert (missing.returncode, missing.stderr) == (3, "neodesk: the file index is missing\n")
    assert run_native(native, ["indexer", "search"], env).returncode == 0, "no words: nothing to look for"
    for args in (["indexer"], ["indexer", "nope"], ["indexer", "search", "-x"]):
        assert run_native(native, args, env).returncode == 2


def test_the_indexer_commands_with_a_service(native: Path, xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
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
        status = run_native(native, ["indexer", "status"], env)
        assert (status.returncode, status.stderr) == (0, "")
        assert SCAN_TIME.search(status.stdout)
        assert status.stdout.startswith("{'files': 3, 'folders': 3, 'watched': 4, 'last_scan_s': ")
        rebuild = run_native(native, ["indexer", "rebuild"], env)
        assert (rebuild.returncode, rebuild.stdout) == (0, "rebuilding\n")
        write_config(xdg_env.config_file, {})
        xdg_env.config_file.write_text("[search]\nindexed_folders = ['Music']\n", encoding="utf-8")
        refused = run_native(native, ["indexer", "rebuild"], env)
        assert (refused.returncode, refused.stderr) == (
            1,
            "neodesk: rebuild: folder 'Music' must be absolute or start with ~\n",
        )


def test_the_bar_validates_config_before_starting(native: Path, xdg_env: paths.XdgDirs) -> None:
    """`neodesk bar` runs the native bar (neodesk-bar), which honours bar.enabled and rejects bad config."""
    env = environment(xdg_env) | {"WAYLAND_DISPLAY": "nowhere"}
    xdg_env.config_file.parent.mkdir(parents=True, exist_ok=True)
    xdg_env.config_file.write_text("[bar]\nenabled = false\n", encoding="utf-8")
    disabled = run_native(native, ["bar"], env)
    assert disabled.returncode == 0
    assert "the bar is off" in disabled.stdout
    xdg_env.config_file.write_text("[bar]\nenabled = 'yes'\n", encoding="utf-8")
    assert run_native(native, ["bar"], env).returncode != 0
