# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI tests for NeoDesk's native xdg-desktop-portal FileChooser backend.

Starts the real ``neodesk-explorer`` binary resident on headless Sway inside the private test session, invokes
``org.freedesktop.impl.portal.FileChooser`` (``OpenFile``, ``SaveFile``, ``SaveFiles``) and
``org.freedesktop.impl.portal.Request.Close`` over the private session bus, drives the real GTK 4 chooser window via
AT-SPI, and asserts exact D-Bus return payloads with zero GTK/GLib warnings.
"""

from __future__ import annotations

import threading
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest
from gi.repository import Gio, GLib

from tests.ui import explorer_driver
from tests.ui.explorer_driver import explorer_built

if TYPE_CHECKING:
    from collections.abc import Callable

PORTAL_BUS = "org.freedesktop.impl.portal.desktop.neodesk"
PORTAL_PATH = "/org/freedesktop/portal/desktop"
CHOOSER_IFACE = "org.freedesktop.impl.portal.FileChooser"
REQUEST_IFACE = "org.freedesktop.impl.portal.Request"
CALL_TIMEOUT_MS = 15_000
JOIN_TIMEOUT_S = 20.0
RESPONSE_OK = 0
RESPONSE_CANCELLED = 1
RESPONSE_OTHER = 2

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]


def _session_bus(env: dict[str, str]) -> Gio.DBusConnection:
    address = env["DBUS_SESSION_BUS_ADDRESS"]
    return Gio.DBusConnection.new_for_address_sync(
        address,
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None,
        None,
    )


def _wait_bus_name(bus: Gio.DBusConnection, name: str) -> bool:
    reply = bus.call_sync(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        GLib.Variant("(s)", (name,)),
        GLib.VariantType("(b)"),
        Gio.DBusCallFlags.NONE,
        CALL_TIMEOUT_MS,
        None,
    )
    return bool(reply.unpack()[0])


def _byte_path(path: Path | str) -> GLib.Variant:
    raw = f"{path}\0".encode()
    return GLib.Variant("ay", raw)


def _start_portal_call(
    env: dict[str, str],
    method: str,
    handle: str,
    title: str,
    options: dict[str, GLib.Variant],
) -> tuple[threading.Thread, dict[str, Any]]:
    box: dict[str, Any] = {}

    def run() -> None:
        bus = _session_bus(env)
        try:
            params = GLib.Variant("(osssa{sv})", (handle, "org.example.App", "", title, options))
            reply = bus.call_sync(
                PORTAL_BUS,
                PORTAL_PATH,
                CHOOSER_IFACE,
                method,
                params,
                GLib.VariantType("(ua{sv})"),
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
            box["result"] = reply.unpack()
        except Exception as exc:  # noqa: BLE001 - capture D-Bus thread error to re-raise on test thread
            box["error"] = exc
        finally:
            bus.close_sync(None)

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    return thread, box


def _finish_call(thread: threading.Thread, box: dict[str, Any]) -> tuple[int, dict[str, Any]]:
    thread.join(timeout=JOIN_TIMEOUT_S)
    assert not thread.is_alive(), "portal D-Bus call timed out"
    if "error" in box:
        raise box["error"]
    code, results = box["result"]
    return int(code), dict(results)


def _click_button(explorer: explorer_driver.Explorer, label: str) -> None:
    assert explorer.wait(lambda: explorer.has(label, "button")), f"button {label!r} did not appear"
    assert explorer.act(label, "button"), f"failed to activate button {label!r}"


def _uri_paths(uris: list[str]) -> list[Path]:
    assert all(u.startswith("file://") for u in uris), f"non-file URIs returned: {uris}"
    paths: list[Path] = []
    for uri in uris:
        local = Gio.File.new_for_uri(uri).get_path()
        assert local is not None, f"URI has no local path: {uri}"
        paths.append(Path(local))
    return paths


def _wait_window(explorer: explorer_driver.Explorer, title: str, predicate: Callable[[], object] | None = None) -> None:
    assert explorer.wait(lambda: title in explorer.titles()), f"chooser {title!r} never appeared: {explorer.titles()}"
    if predicate is not None:
        assert explorer.wait(predicate), f"chooser {title!r} content never became ready"


def test_file_chooser_open_save_cancel_and_request_close(tmp_path: Path) -> None:
    """OpenFile filtering, SaveFile, SaveFiles unique naming, Cancel, and Request.Close all work end-to-end."""
    with explorer_driver.running(tmp_path, open_window=False) as explorer:
        bus = _session_bus(explorer.shell.env)
        try:
            assert explorer.wait(lambda: _wait_bus_name(bus, PORTAL_BUS)), "portal bus name was never owned"
            docs = explorer.home / "Documents"

            # 1. OpenFile with glob filter + choice: report.txt is hidden, notes.md is shown and selectable.
            filters = GLib.Variant(
                "a(sa(us))",
                [("Markdown", [(0, "*.md")]), ("All files", [(0, "*")])],
            )
            choices = GLib.Variant(
                "a(ssa(ss)s)",
                [("readonly", "Open read-only", [], "false")],
            )
            t, box = _start_portal_call(
                explorer.shell.env,
                "OpenFile",
                "/org/freedesktop/portal/desktop/request/test/open1",
                "Pick a note",
                {
                    "accept_label": GLib.Variant("s", "_Choose"),
                    "current_folder": _byte_path(docs),
                    "filters": filters,
                    "choices": choices,
                },
            )
            _wait_window(explorer, "Pick a note", lambda: explorer.has("notes.md"))
            assert not explorer.has("report.txt"), "glob filter *.md should hide report.txt"
            explorer.type("notes.md")
            assert explorer.wait(lambda: explorer.editing("notes.md")), "selecting notes.md did not populate File name"
            _click_button(explorer, "Choose")
            code, results = _finish_call(t, box)
            assert code == RESPONSE_OK
            assert results["uris"] == [(docs / "notes.md").as_uri()]
            assert results["current_filter"] == ("Markdown", [(0, "*.md")])
            assert results["choices"] == [("readonly", "false")]
            assert results["writable"] is True

            # 2. SaveFile with suggested current_name returns target URI cleanly.
            t, box = _start_portal_call(
                explorer.shell.env,
                "SaveFile",
                "/org/freedesktop/portal/desktop/request/test/save1",
                "Save Export",
                {
                    "current_folder": _byte_path(docs),
                    "current_name": GLib.Variant("s", "export.csv"),
                },
            )
            _wait_window(explorer, "Save Export", lambda: explorer.has("Save", "button"))
            _click_button(explorer, "Save")
            code, results = _finish_call(t, box)
            assert code == RESPONSE_OK
            assert results["uris"] == [(docs / "export.csv").as_uri()]

            # 3. SaveFiles resolves unique names without clobbering existing report.txt.
            t, box = _start_portal_call(
                explorer.shell.env,
                "SaveFiles",
                "/org/freedesktop/portal/desktop/request/test/save_many",
                "Save Batch",
                {
                    "current_folder": _byte_path(docs),
                    "files": GLib.Variant("aay", [b"report.txt\0", b"fresh.txt\0"]),
                },
            )
            _wait_window(explorer, "Save Batch", lambda: explorer.has("Save", "button"))
            _click_button(explorer, "Save")
            code, results = _finish_call(t, box)
            assert code == RESPONSE_OK
            assert _uri_paths(results["uris"]) == [docs / "report (1).txt", docs / "fresh.txt"]

            # 4. Clicking Cancel returns RESPONSE_CANCELLED (1) and empty results.
            t, box = _start_portal_call(
                explorer.shell.env,
                "OpenFile",
                "/org/freedesktop/portal/desktop/request/test/cancel1",
                "Cancel Me",
                {"current_folder": _byte_path(docs)},
            )
            _wait_window(explorer, "Cancel Me", lambda: explorer.has("Cancel", "button"))
            _click_button(explorer, "Cancel")
            code, results = _finish_call(t, box)
            assert code == RESPONSE_CANCELLED
            assert results == {}

            # 5. Calling Request.Close() remotely dismisses the dialog and returns RESPONSE_OTHER (2).
            close_handle = "/org/freedesktop/portal/desktop/request/test/close1"
            t, box = _start_portal_call(
                explorer.shell.env,
                "OpenFile",
                close_handle,
                "Remote Close",
                {"current_folder": _byte_path(docs)},
            )
            _wait_window(explorer, "Remote Close")
            bus.call_sync(
                PORTAL_BUS,
                close_handle,
                REQUEST_IFACE,
                "Close",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
            code, results = _finish_call(t, box)
            assert code == RESPONSE_OTHER
            assert results == {}
            assert explorer.wait(lambda: "Remote Close" not in explorer.titles())
        finally:
            bus.close_sync(None)
