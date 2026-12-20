#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""NeoDesk OS PXE HTTP ISO server and live install telemetry receiver.

Serves two LAN-scoped HTTP listeners:
  1. ISO/iPXE port (default 8080): serves `/boot.ipxe` and read-only ISO files under
     `/arch/...` with full HTTP Range (`206 Partial Content`) support for ArchISO PXE.
  2. Monitor port (default 8081): receives hardware inventory and live journal/installer
     log streams from PXE-booted target machines (authenticated by ephemeral Bearer token
     and restricted to the configured LAN subnet).
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime as dt
import hmac
import http.server
import ipaddress
import os
import re
import socketserver
import sys
import threading
from http import HTTPStatus
from pathlib import Path
from typing import Final, cast, override

RANGE_RE: Final[re.Pattern[str]] = re.compile(r"^bytes=(\d*)-(\d*)$")
COPY_CHUNK: Final[int] = 256 * 1024
MIN_TOKEN_LEN: Final[int] = 16
MAX_POST_BYTES: Final[int] = 2 * 1024 * 1024


@dataclasses.dataclass(frozen=True, slots=True)
class _BootConfig:
    host_ip: str
    http_port: int
    monitor_port: int
    token: str
    nbd_export: str
    has_ssh_key: bool


class _MonitorState:
    def __init__(self, iso_root: Path, log_dir: Path, subnet: ipaddress.IPv4Network) -> None:
        self.iso_root = iso_root.resolve()
        self.log_dir = log_dir
        self.subnet = subnet
        self.token = ""
        self.boot_ipxe = b""
        self.ssh_pubkey: bytes | None = None
        self.log_lock = threading.Lock()
        self.log_dir.mkdir(parents=True, exist_ok=True)
        self.live_log = self.log_dir / "live.log"
        self.events_log = self.log_dir / "events.log"
        self.inventory_file = self.log_dir / "inventory.txt"

    def record_event(self, text: str) -> None:
        line = f"[{_utc_now()}] {text}\n"
        with self.log_lock:
            with self.events_log.open("a", encoding="utf-8") as fh:
                fh.write(line)
            with self.live_log.open("a", encoding="utf-8") as fh:
                fh.write(f"[pxe-server] {line}")
        sys.stdout.write(line)
        sys.stdout.flush()

    def record_inventory(self, client_ip: str, body: str) -> None:
        header = f"### client={client_ip} received={_utc_now()}\n"
        with self.log_lock:
            with self.inventory_file.open("a", encoding="utf-8") as fh:
                fh.write(header)
                fh.write(body)
                if not body.endswith("\n"):
                    fh.write("\n")
            with self.live_log.open("a", encoding="utf-8") as fh:
                fh.write(f"[inventory {client_ip}] received ({len(body)} bytes) -> {self.inventory_file}\n")
        self.record_event(f"INVENTORY received from {client_ip} ({len(body)} bytes)")

    def record_logs(self, client_ip: str, stream: str, body: str) -> None:
        ts = _utc_now()
        with self.log_lock, self.live_log.open("a", encoding="utf-8") as fh:
            for raw in body.splitlines():
                fh.write(f"[{ts}] [{client_ip}] [{stream}] {raw}\n")
        if stream == "installer":
            for raw in body.splitlines():
                sys.stdout.write(f"[installer {client_ip}] {raw}\n")
            sys.stdout.flush()


class _PxeHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(
        self,
        server_address: tuple[str, int],
        handler_cls: type[http.server.BaseHTTPRequestHandler],
        state: _MonitorState,
    ) -> None:
        self.state = state
        super().__init__(server_address, handler_cls)


def _utc_now() -> str:
    return dt.datetime.now(dt.UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def _client_in_subnet(client_ip: str, subnet: ipaddress.IPv4Network) -> bool:
    try:
        addr = ipaddress.ip_address(client_ip)
    except ValueError:
        return False
    if addr.is_loopback:
        return True
    return isinstance(addr, ipaddress.IPv4Address) and addr in subnet


def _safe_under_root(root: Path, rel_path: str) -> Path | None:
    cleaned = rel_path.lstrip("/")
    if "\x00" in cleaned:
        return None
    candidate = (root / cleaned).resolve()
    try:
        candidate.relative_to(root)
    except ValueError:
        return None
    return candidate


def _parse_range_header(range_hdr: str, size: int) -> tuple[int, int] | None:
    match = RANGE_RE.match(range_hdr.strip())
    if not match:
        return None
    s_raw, e_raw = match.groups()
    if s_raw == "" and e_raw == "":
        return None
    if s_raw == "":
        suffix = int(e_raw)
        start = max(0, size - suffix)
        end = size - 1
    else:
        start = int(s_raw)
        end = int(e_raw) if e_raw else size - 1
    if start >= size or end < start:
        return None
    return start, min(end, size - 1)


def _render_boot_ipxe(cfg: _BootConfig) -> bytes:
    base_url = f"http://{cfg.host_ip}:{cfg.http_port}"
    mon_url = f"http://{cfg.host_ip}:{cfg.monitor_port}"
    extra_mon = f"neodesk.pxe_monitor={mon_url} neodesk.pxe_token={cfg.token}"
    if cfg.has_ssh_key:
        extra_mon += f" neodesk.pxe_ssh_key_url={mon_url}/v1/authorized_keys"
    common = (
        "archisobasedir=arch ip=dhcp BOOTIF=01-${netX/mac:hexhyp} "
        "loglevel=4 systemd.show_status=auto nvidia_drm.modeset=1 "
        f"{extra_mon}"
    )
    script = (
        "#!ipxe\n"
        f"echo NeoDesk OS PXE Boot ({base_url})\n"
        "menu NeoDesk OS Network Boot (Monitored Live Installer)\n"
        "item --default nbd_ram     NeoDesk OS Live Installer (NBD Copy-to-RAM - recommended, 8GB+ RAM)\n"
        "item nbd_lowram            NeoDesk OS Live Installer (NBD Streamed - low-RAM 4-6GB, Ethernet only)\n"
        "item http                  NeoDesk OS Live Installer (HTTP Copy-to-RAM - 12GB+ RAM)\n"
        "item shell                 iPXE Debug Shell\n"
        "choose --timeout 5000 --default nbd_ram selected || set selected nbd_ram\n"
        "goto ${selected}\n"
        "\n"
        ":nbd_ram\n"
        f"echo Loading kernel and initramfs from {base_url} (NBD Copy-to-RAM, 3.9GB single copy)...\n"
        f"kernel {base_url}/arch/boot/x86_64/vmlinuz-linux-zen "
        f"initrd=initramfs-linux-zen.img archiso_nbd_srv={cfg.host_ip} "
        f"archiso_nbd_name={cfg.nbd_export} copytoram=y copytoram_size=80% {common}\n"
        f"initrd {base_url}/arch/boot/x86_64/initramfs-linux-zen.img\n"
        "boot\n"
        "\n"
        ":nbd_lowram\n"
        f"echo Loading kernel and initramfs from {base_url} (NBD Streamed low-RAM mode)...\n"
        f"kernel {base_url}/arch/boot/x86_64/vmlinuz-linux-zen "
        f"initrd=initramfs-linux-zen.img archiso_nbd_srv={cfg.host_ip} "
        f"archiso_nbd_name={cfg.nbd_export} copytoram=n systemd.mask=NetworkManager.service {common}\n"
        f"initrd {base_url}/arch/boot/x86_64/initramfs-linux-zen.img\n"
        "boot\n"
        "\n"
        ":http\n"
        f"echo Loading kernel and initramfs from {base_url} (HTTP copy-to-RAM mode)...\n"
        f"kernel {base_url}/arch/boot/x86_64/vmlinuz-linux-zen "
        f"initrd=initramfs-linux-zen.img archiso_http_srv={base_url}/ {common}\n"
        f"initrd {base_url}/arch/boot/x86_64/initramfs-linux-zen.img\n"
        "boot\n"
        "\n"
        ":shell\n"
        "shell\n"
    )
    return script.encode("utf-8")


class _IsoHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _state(self) -> _MonitorState:
        return cast("_PxeHTTPServer", self.server).state

    @override
    def log_message(self, format: str, *args: object) -> None:
        return

    def do_HEAD(self) -> None:
        self._serve(send_body=False)

    def do_GET(self) -> None:
        self._serve(send_body=True)

    def _serve_boot_ipxe(self, state: _MonitorState, *, send_body: bool) -> None:
        data = state.boot_ipxe
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if send_body:
            self.wfile.write(data)
        state.record_event(f"HTTP {self.command} /boot.ipxe served to {self.client_address[0]}")

    def _stream_file(self, target: Path, start: int, length: int) -> None:
        with target.open("rb") as fh:
            fh.seek(start)
            remaining = length
            while remaining > 0:
                chunk = fh.read(min(COPY_CHUNK, remaining))
                if not chunk:
                    break
                try:
                    self.wfile.write(chunk)
                except BrokenPipeError:
                    return
                remaining -= len(chunk)

    def _serve(self, *, send_body: bool) -> None:
        state = self._state()
        client_ip = self.client_address[0]
        if not _client_in_subnet(client_ip, state.subnet):
            self.send_error(HTTPStatus.FORBIDDEN, "Forbidden")
            return
        req_path = self.path.split("?", 1)[0]
        if req_path == "/boot.ipxe":
            self._serve_boot_ipxe(state, send_body=send_body)
            return

        target = _safe_under_root(state.iso_root, req_path)
        if target is None or not target.is_file():
            self.send_error(HTTPStatus.NOT_FOUND, "Not Found")
            return

        size = target.stat().st_size
        start, end = 0, size - 1
        status = HTTPStatus.OK
        range_hdr = self.headers.get("Range")
        if range_hdr:
            parsed = _parse_range_header(range_hdr, size)
            if parsed is None:
                self.send_error(HTTPStatus.REQUESTED_RANGE_NOT_SATISFIABLE, "Range Not Satisfiable")
                return
            start, end = parsed
            status = HTTPStatus.PARTIAL_CONTENT

        length = end - start + 1
        self.send_response(status)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(length))
        if status == HTTPStatus.PARTIAL_CONTENT:
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.end_headers()
        state.record_event(f"HTTP {self.command} {req_path} ({int(status)}, {length} B) -> {client_ip}")
        if send_body:
            self._stream_file(target, start, length)


class _MonitorHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _state(self) -> _MonitorState:
        return cast("_PxeHTTPServer", self.server).state

    @override
    def log_message(self, format: str, *args: object) -> None:
        return

    def _authorized(self, state: _MonitorState) -> bool:
        if not _client_in_subnet(self.client_address[0], state.subnet):
            return False
        auth = self.headers.get("Authorization", "")
        prefix = "Bearer "
        if not auth.startswith(prefix):
            return False
        return hmac.compare_digest(auth[len(prefix) :].strip(), state.token)

    def _send_json_ok(self) -> None:
        body = b'{"ok":true}\n'
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        state = self._state()
        if not _client_in_subnet(self.client_address[0], state.subnet):
            self.send_error(HTTPStatus.FORBIDDEN, "Forbidden")
            return
        req_path = self.path.split("?", 1)[0]
        if req_path == "/v1/health":
            self._send_json_ok()
            return
        if req_path != "/v1/authorized_keys":
            self.send_error(HTTPStatus.NOT_FOUND, "Not Found")
            return
        if not self._authorized(state):
            self.send_error(HTTPStatus.UNAUTHORIZED, "Unauthorized")
            return
        if not state.ssh_pubkey:
            self.send_error(HTTPStatus.NOT_FOUND, "Not Configured")
            return
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(state.ssh_pubkey)))
        self.end_headers()
        self.wfile.write(state.ssh_pubkey)
        state.record_event(f"SSH ephemeral public key fetched by {self.client_address[0]}")

    def do_POST(self) -> None:
        state = self._state()
        if not self._authorized(state):
            self.send_error(HTTPStatus.UNAUTHORIZED, "Unauthorized")
            return
        try:
            content_len = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            self.send_error(HTTPStatus.BAD_REQUEST, "Bad Content-Length")
            return
        if content_len < 0 or content_len > MAX_POST_BYTES:
            self.send_error(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, "Payload Too Large")
            return
        text = self.rfile.read(content_len).decode("utf-8", errors="replace")
        req_path = self.path.split("?", 1)[0]
        client_ip = self.client_address[0]
        if req_path == "/v1/inventory":
            state.record_inventory(client_ip, text)
            self._send_json_ok()
            return
        if req_path == "/v1/logs":
            stream = self.headers.get("X-NeoDesk-Stream", "log").strip()[:32] or "log"
            state.record_logs(client_ip, stream, text)
            self._send_json_ok()
            return
        self.send_error(HTTPStatus.NOT_FOUND, "Not Found")


def _parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="NeoDesk OS PXE HTTP + Live Install Monitor Server")
    parser.add_argument("--bind", required=True, help="LAN IP address to bind (e.g. 10.10.11.171)")
    parser.add_argument("--subnet", required=True, help="Allowed LAN CIDR (e.g. 10.10.11.0/24)")
    parser.add_argument("--iso-root", required=True, type=Path, help="Read-only mounted NeoDesk OS ISO root")
    parser.add_argument("--log-dir", required=True, type=Path, help="Directory for live telemetry logs")
    parser.add_argument("--http-port", type=int, default=8080, help="HTTP ISO/iPXE port")
    parser.add_argument("--monitor-port", type=int, default=8081, help="Live telemetry receiver port")
    parser.add_argument("--nbd-export", default="neodesk", help="NBD export name")
    parser.add_argument("--token-file", required=True, type=Path, help="0600 file containing session Bearer token")
    parser.add_argument("--ssh-pubkey", type=Path, default=None, help="Optional ephemeral SSH public key file")
    return parser.parse_args()


def main() -> int:
    """Start the LAN PXE HTTP and live install monitor servers."""
    args = _parse_args()
    subnet = ipaddress.IPv4Network(args.subnet, strict=False)
    token = args.token_file.read_text(encoding="utf-8").strip()
    if len(token) < MIN_TOKEN_LEN:
        err = f"pxe-monitor-server: token-file must contain at least {MIN_TOKEN_LEN} characters"
        raise SystemExit(err)

    ssh_pubkey = args.ssh_pubkey.read_bytes() if args.ssh_pubkey is not None and args.ssh_pubkey.is_file() else None
    boot_cfg = _BootConfig(
        host_ip=args.bind,
        http_port=args.http_port,
        monitor_port=args.monitor_port,
        token=token,
        nbd_export=args.nbd_export,
        has_ssh_key=ssh_pubkey is not None,
    )
    state = _MonitorState(iso_root=args.iso_root, log_dir=args.log_dir, subnet=subnet)
    state.token = token
    state.ssh_pubkey = ssh_pubkey
    state.boot_ipxe = _render_boot_ipxe(boot_cfg)

    iso_srv = _PxeHTTPServer((args.bind, args.http_port), _IsoHandler, state)
    mon_srv = _PxeHTTPServer((args.bind, args.monitor_port), _MonitorHandler, state)
    t_iso = threading.Thread(target=iso_srv.serve_forever, name="pxe-iso-http", daemon=True)
    t_mon = threading.Thread(target=mon_srv.serve_forever, name="pxe-monitor-http", daemon=True)
    t_iso.start()
    t_mon.start()

    state.record_event(
        f"NeoDesk PXE HTTP ready on http://{args.bind}:{args.http_port}/boot.ipxe | "
        f"Monitor ready on http://{args.bind}:{args.monitor_port}/v1/health | "
        f"subnet={subnet} | pid={os.getpid()}"
    )

    try:
        t_iso.join()
        t_mon.join()
    except KeyboardInterrupt:
        pass
    finally:
        iso_srv.shutdown()
        mon_srv.shutdown()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
