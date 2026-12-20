# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Spike (File Explorer, Phase 0): which toolkits' Open/Save dialogs reach a FileChooser portal back end.

File Explorer is to be the system's file dialog, as Explorer is on Windows, by implementing the portal back end
``org.freedesktop.impl.portal.FileChooser`` (docs/native/files-port.md, WIN-11, Q21). Here, in the private test
session (its own session bus, the headless test compositor; nothing of the owner's), ``xdg-desktop-portal`` runs with
a configuration that sends FileChooser to a test back end (``tests/spikes/portal_backend.py``), and one small program
per toolkit asks for a file, with and without each toolkit's portal switch: GTK 4 (Python), GTK 3 (Python), zenity
(GTK 4), Qt 6 and Qt 5 (compiled here), Google Chrome and Electron. A run "reached the back end" when the back end
logged its call, and "got the file" when the program reported the file the back end chose; a program that did
neither within the time limit showed its own dialog (the compositor's window list says which).

Run: ``packaging/test-scope.sh .venv/bin/python -m tests.spikes.portal_filechooser [report.json]``
"""

import base64
import contextlib
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

from tests.ui.harness import Session, headless_sway

if TYPE_CHECKING:
    from collections.abc import Iterator

PORTAL = "/usr/lib/xdg-desktop-portal"
DESKTOP = "NeoDeskTest"
BACKEND_NAME = "neodesktest"
WAIT_S = 12.0
START_S = 20.0
POLL_S = 0.1
CHOSEN = "chosen.txt"
PORTAL_FILE = f"""[portal]
DBusName=org.freedesktop.impl.portal.desktop.{BACKEND_NAME}
Interfaces=org.freedesktop.impl.portal.FileChooser;
"""
PORTALS_CONF = f"""[preferred]
default=none
org.freedesktop.impl.portal.FileChooser={BACKEND_NAME}
"""
GTK4_CLIENT = """
import gi, sys
gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk
app = Gtk.Application(application_id="org.neodesk.SpikePortalGtk4", flags=Gio.ApplicationFlags.NON_UNIQUE)
def done(dialog, result):
    try:
        print("chosen", dialog.open_finish(result).get_uri(), flush=True)
    except GLib.Error as error:
        print("error", error.message, flush=True)
    app.quit()
def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="GTK 4 client")
    window.present()
    Gtk.FileDialog(title="Spike open (GTK 4)").open(window, None, done)
app.connect("activate", activate)
app.run([])
"""
GTK3_CLIENT = """
import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk
native = Gtk.FileChooserNative.new("Spike open (GTK 3)", None, Gtk.FileChooserAction.OPEN, None, None)
def response(dialog, answer):
    if answer == Gtk.ResponseType.ACCEPT:
        print("chosen", dialog.get_uri(), flush=True)
    else:
        print("error", answer, flush=True)
    Gtk.main_quit()
native.connect("response", response)
native.show()
Gtk.main()
"""
QT_CLIENT = """#include <QApplication>
#include <QFileDialog>
#include <cstdio>
int main(int argc, char **argv) {
    QApplication app(argc, argv);
    QString file = QFileDialog::getOpenFileName(nullptr, "Spike open (Qt)");
    std::printf("chosen %s\\n", qPrintable(file));
    return 0;
}
"""
PAGE = """<!doctype html><title>waiting</title>
<input id="f" type="file" onchange="document.title = 'chosen ' + this.files[0].name">
"""
ELECTRON_MAIN = """const { app, dialog } = require("electron");
app.whenReady().then(async () => {
  const answer = await dialog.showOpenDialog({ title: "Spike open (Electron)" });
  console.log("chosen " + (answer.filePaths[0] || "(none)"));
  app.quit();
});
"""


@dataclass
class Client:
    """One program asking for a file, and the environment it runs with."""

    name: str
    argv: list[str]
    env: dict[str, str] = field(default_factory=dict)
    note: str = ""


@dataclass
class Portal:
    """The running portal and its back end."""

    env: dict[str, str]
    log: Path
    chosen: Path

    def calls(self) -> list[dict[str, Any]]:
        """The back end's calls so far."""
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text(encoding="utf-8").splitlines()]


def _has_owner(env: dict[str, str], name: str) -> bool:
    done = subprocess.run(  # noqa: S603 - the system's gdbus with fixed arguments
        [
            "/usr/bin/gdbus",
            "call",
            "--session",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
            "org.freedesktop.DBus.NameHasOwner",
            name,
        ],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    return "true" in done.stdout


def _stop(process: subprocess.Popen[Any]) -> None:
    process.terminate()
    try:
        process.wait(timeout=START_S)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


@contextlib.contextmanager
def portal(session: Session, work: Path) -> Iterator[Portal]:
    """``xdg-desktop-portal`` on the session's private bus, with FileChooser sent to the test back end."""
    portals = work / "portals"
    portals.mkdir()
    (portals / f"{BACKEND_NAME}.portal").write_text(PORTAL_FILE, encoding="utf-8")
    # With XDG_DESKTOP_PORTAL_DIR set (a test's override), the portal reads its configuration from that folder only,
    # as "<desktop>-portals.conf"; on the owner's system it would be ~/.config/xdg-desktop-portal/hyprland-portals.conf.
    (portals / f"{DESKTOP.lower()}-portals.conf").write_text(PORTALS_CONF, encoding="utf-8")
    chosen = work / CHOSEN
    chosen.write_text("the file the back end chose\n", encoding="utf-8")
    env = session.env | {
        "XDG_CURRENT_DESKTOP": DESKTOP,
        "XDG_DESKTOP_PORTAL_DIR": str(portals),
        "GDK_BACKEND": "wayland",
    }
    log = work / "backend.jsonl"
    backend = subprocess.Popen(  # noqa: S603 - this interpreter running the spike's back end
        [sys.executable, "-m", "tests.spikes.portal_backend", str(log), chosen.as_uri()],
        env=env,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert backend.stdout is not None
        if backend.stdout.readline().strip() != "ready":
            msg = "the test back end did not start"
            raise RuntimeError(msg)
        with (work / "portal.log").open("w") as portal_log:
            frontend = subprocess.Popen(  # noqa: S603 - the system's portal on the private bus
                [PORTAL, "--verbose"], env=env, stdout=portal_log, stderr=subprocess.STDOUT
            )
            try:
                deadline = time.monotonic() + START_S
                while not _has_owner(env, "org.freedesktop.portal.Desktop"):
                    if frontend.poll() is not None or time.monotonic() > deadline:
                        msg = f"xdg-desktop-portal did not start; see {work / 'portal.log'}"
                        raise RuntimeError(msg)
                    time.sleep(POLL_S)
                yield Portal(env, log, chosen)
            finally:
                _stop(frontend)
    finally:
        _stop(backend)


def _windows(env: dict[str, str]) -> list[str]:
    """The titles of the compositor's windows (Sway's tree)."""
    sockets = list(Path(env["XDG_RUNTIME_DIR"]).glob("sway-ipc.*.sock"))
    if not sockets:
        return []
    done = subprocess.run(  # noqa: S603 - the test compositor's own swaymsg
        ["/usr/bin/swaymsg", "-s", str(sockets[0]), "-t", "get_tree"], capture_output=True, text=True, check=False
    )
    titles: list[str] = []
    stack = [json.loads(done.stdout)] if done.returncode == 0 else []
    while stack:
        node = stack.pop()
        if node.get("type") in {"con", "floating_con"} and node.get("name"):
            titles.append(str(node["name"]))
        stack += node.get("nodes", []) + node.get("floating_nodes", [])
    return sorted(titles)


def try_client(client: Client, found: Portal, work: Path) -> dict[str, Any]:
    """Run one client until it reports a file or the time is up; what happened."""
    before = len(found.calls())
    out = work / f"{client.name}.out"
    with out.open("w") as output:
        process = subprocess.Popen(  # noqa: S603 - the spike's clients
            client.argv, env=found.env | client.env, stdout=output, stderr=subprocess.STDOUT, cwd=work
        )
        deadline = time.monotonic() + WAIT_S
        while time.monotonic() < deadline and process.poll() is None:
            if len(found.calls()) > before and "chosen" in out.read_text(encoding="utf-8", errors="replace"):
                break
            time.sleep(POLL_S)
        windows = _windows(found.env)
        if process.poll() is None:
            _stop(process)
    text = out.read_text(encoding="utf-8", errors="replace")
    calls = found.calls()[before:]
    chosen_lines = [line for line in text.splitlines() if line.startswith("chosen")]
    return {
        "client": client.name,
        "env": client.env,
        "note": client.note,
        "reached_backend": bool(calls),
        "backend_calls": calls,
        "got_the_file": any(CHOSEN in line for line in chosen_lines),
        "client_said": chosen_lines[-1:] or [line for line in text.splitlines() if "rror" in line][-2:],
        "windows_when_waiting": windows,
    }


def build_qt(work: Path, major: int) -> Path | None:
    """The Qt client compiled against Qt ``major`` (None when Qt's development files are missing)."""
    source = work / f"qt{major}_client.cpp"
    source.write_text(QT_CLIENT, encoding="utf-8")
    flags = subprocess.run(  # noqa: S603 - pkg-config with fixed arguments
        ["/usr/bin/pkg-config", "--cflags", "--libs", f"Qt{major}Widgets"], capture_output=True, text=True, check=False
    )
    if flags.returncode != 0:
        return None
    binary = work / f"qt{major}_client"
    subprocess.run(  # noqa: S603 - the system's compiler on the spike's own source
        ["/usr/bin/g++", "-fPIC", "-O0", "-o", str(binary), str(source), *flags.stdout.split()],
        check=True,
        capture_output=True,
    )
    return binary


def clients(work: Path) -> list[Client]:
    """Every client to try, each with and without its toolkit's portal switch."""
    python = sys.executable
    found = [
        Client("gtk4", [python, "-c", GTK4_CLIENT], note="GTK 4 Gtk.FileDialog, defaults"),
        Client("gtk4-portals", [python, "-c", GTK4_CLIENT], {"GDK_DEBUG": "portals"}, "GDK_DEBUG=portals"),
        Client("gtk3", [python, "-c", GTK3_CLIENT], note="GTK 3 Gtk.FileChooserNative, defaults"),
        Client("gtk3-portal", [python, "-c", GTK3_CLIENT], {"GTK_USE_PORTAL": "1"}, "GTK_USE_PORTAL=1"),
        Client("zenity", ["/usr/bin/zenity", "--file-selection"], note="zenity (GTK 4), defaults"),
    ]
    for major, platform in ((6, "offscreen"), (5, "wayland")):
        binary = build_qt(work, major)
        if binary is None:
            continue
        base = {"QT_QPA_PLATFORM": platform}
        found += [
            Client(f"qt{major}", [str(binary)], base, f"Qt {major} QFileDialog, platform {platform}, default theme"),
            Client(
                f"qt{major}-portal",
                [str(binary)],
                base | {"QT_QPA_PLATFORMTHEME": "xdgdesktopportal"},
                "QT_QPA_PLATFORMTHEME=xdgdesktopportal",
            ),
            Client(f"qt{major}-qt5ct", [str(binary)], base | {"QT_QPA_PLATFORMTHEME": "qt5ct"}, "qt5ct theme"),
        ]
    electron = shutil.which("electron42") or shutil.which("electron")
    if electron is not None:
        app = work / "electron-app"
        app.mkdir()
        (app / "main.js").write_text(ELECTRON_MAIN, encoding="utf-8")
        (app / "package.json").write_text('{"name": "spike", "main": "main.js"}', encoding="utf-8")
        argv = [electron, "--ozone-platform=wayland", "--no-sandbox", "--disable-gpu", str(app)]
        found += [
            Client("electron", argv, note=f"{Path(electron).name} dialog.showOpenDialog, defaults"),
            Client("electron-gtk-use-portal", argv, {"GTK_USE_PORTAL": "1"}, "GTK_USE_PORTAL=1"),
        ]
    return found


# Chrome: a page with a file input, clicked with a user gesture through the DevTools protocol.


def _websocket(url: str) -> socket.socket:
    host_port, _, path = url.removeprefix("ws://").partition("/")
    host, _, port = host_port.partition(":")
    connection = socket.create_connection((host, int(port)), timeout=WAIT_S)
    key = base64.b64encode(os.urandom(16)).decode()
    request = (
        f"GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
    connection.sendall(request.encode())
    answer = b""
    while b"\r\n\r\n" not in answer:
        answer += connection.recv(4096)
    if b" 101 " not in answer.split(b"\r\n", 1)[0]:
        msg = f"DevTools refused the connection: {answer[:200]!r}"
        raise RuntimeError(msg)
    return connection


def _send(connection: socket.socket, message: dict[str, Any]) -> dict[str, Any]:
    payload = json.dumps(message).encode()
    mask = os.urandom(4)
    header = bytes([0x81])
    length = len(payload)
    if length < 126:
        header += bytes([0x80 | length])
    else:
        header += bytes([0x80 | 126]) + struct.pack(">H", length)
    connection.sendall(header + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
    while True:
        first = connection.recv(2)
        length = first[1] & 0x7F
        if length == 126:
            length = struct.unpack(">H", connection.recv(2))[0]
        elif length == 127:
            length = struct.unpack(">Q", connection.recv(8))[0]
        data = b""
        while len(data) < length:
            data += connection.recv(length - len(data))
        reply: dict[str, Any] = json.loads(data)
        if reply.get("id") == message["id"]:
            return reply


def try_chrome(found: Portal, work: Path, extra_env: dict[str, str], name: str) -> dict[str, Any]:
    """Google Chrome on the test compositor clicking a file input; what happened."""
    chrome = shutil.which("google-chrome-stable") or shutil.which("chromium")
    if chrome is None:
        return {"client": name, "skipped": "no Chrome or Chromium installed"}
    profile = work / f"{name}-profile"
    page = work / "page.html"
    page.write_text(PAGE, encoding="utf-8")
    before = len(found.calls())
    argv = [
        chrome,
        "--ozone-platform=wayland",
        f"--user-data-dir={profile}",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-gpu",
        "--remote-debugging-port=0",
        page.as_uri(),
    ]
    title, windows = "", []
    with (work / f"{name}.log").open("w") as log:
        process = subprocess.Popen(argv, env=found.env | extra_env, stdout=log, stderr=subprocess.STDOUT)  # noqa: S603
        try:
            port_file = profile / "DevToolsActivePort"
            deadline = time.monotonic() + START_S
            while not port_file.exists():
                if process.poll() is not None or time.monotonic() > deadline:
                    return {"client": name, "error": "Chrome did not start", "log": _tail(work / f"{name}.log")}
                time.sleep(POLL_S)
            time.sleep(1.0)
            port = port_file.read_text(encoding="utf-8").split()[0]
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=WAIT_S) as response:
                targets = json.load(response)
            target = next(t for t in targets if t.get("type") == "page")
            connection = _websocket(target["webSocketDebuggerUrl"])
            click = "document.getElementById('f').click()"
            _send(
                connection,
                {"id": 1, "method": "Runtime.evaluate", "params": {"expression": click, "userGesture": True}},
            )
            deadline = time.monotonic() + WAIT_S
            while time.monotonic() < deadline and not title.startswith("chosen"):
                time.sleep(POLL_S * 5)
                reply = _send(
                    connection, {"id": 2, "method": "Runtime.evaluate", "params": {"expression": "document.title"}}
                )
                title = str(reply.get("result", {}).get("result", {}).get("value", ""))
            windows = _windows(found.env)
            connection.close()
        finally:
            _stop(process)
    calls = found.calls()[before:]
    return {
        "client": name,
        "env": extra_env,
        "note": f"{Path(chrome).name} <input type=file>, clicked with a user gesture",
        "reached_backend": bool(calls),
        "backend_calls": calls,
        "got_the_file": title == f"chosen {CHOSEN}",
        "client_said": [title],
        "windows_when_waiting": windows,
    }


def _tail(path: Path) -> str:
    return path.read_text(encoding="utf-8", errors="replace")[-1500:]


def run(work: Path) -> dict[str, Any]:
    """Every client against the test back end."""
    results: list[dict[str, Any]] = []
    with headless_sway(work, gpu=True) as session, portal(session, work) as found:
        for client in clients(work):
            results.append(try_client(client, found, work))
            print(json.dumps(results[-1]), flush=True)  # noqa: T201 - progress
        for name, extra in (("chrome", {}), ("chrome-gtk-use-portal", {"GTK_USE_PORTAL": "1"})):
            results.append(try_chrome(found, work, extra, name))
            print(json.dumps(results[-1]), flush=True)  # noqa: T201 - progress
        portal_log = _tail(work / "portal.log")
    return {"portal": PORTAL, "desktop": DESKTOP, "results": results, "portal_log_tail": portal_log}


def main(argv: list[str]) -> int:
    """Run the spike and write its report (when a path is given)."""
    with tempfile.TemporaryDirectory(prefix="spike-portal-") as folder:
        report = run(Path(folder))
    if argv:
        Path(argv[0]).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
