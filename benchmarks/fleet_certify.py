#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Resource-guarded, recipe-saving 20,000-app bare-metal certification harness (`H249`).

Discovers, installs into isolated disposable workspaces (using Btrfs CoW Wine prefixes
when available and zero-sudo extracted Arch roots), runs real GPU Wayland (`neodesk-comp
--headless` + `grim` interior pixel check) or real binary CLI verification, saves exact
reproducible recipes to `reports/compat-recipes.jsonl`, records per-device provenance into
`reports/fleet-results-<device>.jsonl`, and immediately purges every temporary installer,
prefix, and cache after each app.

When a new test machine (e.g. `neodesk-acer` with NVIDIA GTX 1080 Ti) comes online, replay
every saved verified recipe with:
    python3 benchmarks/fleet_certify.py --replay reports/compat-recipes.jsonl --device gtx1080ti
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import fcntl
import hashlib
import json
import math
import os
import re
import shlex
import shutil
import signal
import socket
import sqlite3
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET
import zipfile
import zlib
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from benchmarks import claims, window_proof  # noqa: E402
from benchmarks.claims import is_error_text  # noqa: E402

FLEET_CATALOG = REPO_ROOT / "docs" / "compat-index" / "fleet-catalog.json"
RECIPES_PATH = REPO_ROOT / "reports" / "compat-recipes.jsonl"
WINGET_DB = Path.home() / ".cache" / "neodesk" / "winget" / "index.db"

COMP_BIN = "/usr/bin/neodesk-comp"
GRIM_BIN = "/usr/bin/grim"
WINE_BIN = "/usr/bin/wine"
WINESERVER_BIN = "/usr/bin/wineserver"

PNG_SIG = b"\x89PNG\r\n\x1a\n"
USER_AGENT = "NeoDesk-Compat-Harness/2.0 (+https://github.com/RandyNorthrup/neodesk)"
CLI_PROBES = [["--version"], ["-V"], ["-v"], ["--help"], ["-h"], ["help"], ["version"]]
WIN_CLI_PROBES = [["--version"], ["--help"], ["-h"], ["/?"], ["-V"]]
CRASH_MARKERS = (
    "unhandled exception",
    "page fault",
    "segmentation fault",
    "wine: call from",
    "err:seh:",
    "cannot execute binary",
    "bad exe format",
    "error while loading shared libraries",
    "cannot open shared object file",
    "illegal instruction",
    "floating point exception",
    "aborted (core dumped)",
)
SKIP_ARCH_BIN_PREFIXES = (
    "lib32-",
    "linux-",
    "nvidia-",
    "firmware-",
    "ttf-",
    "otf-",
    "noto-fonts",
    "adobe-source-",
    "kde-l10n",
    "firefox-i18n",
    "thunderbird-i18n",
    "hunspell-",
    "hyphen-",
    "mythes-",
    "aspell-",
    "man-pages-",
    "virtualbox-guest",
    "dkms",
)
SKIP_ARCH_PREFIXES = SKIP_ARCH_BIN_PREFIXES + (
    "texlive-",
    "haskell-",
    "r-",
    "perl-",
    "python-",
    "ruby-",
    "php-",
    "go-",
    "mingw-",
    "cross-",
    "arm-",
    "aarch64-",
    "riscv",
    "libreoffice-",
)
SKIP_ARCH_SUFFIXES = (
    "-docs",
    "-doc",
    "-headers",
    "-debug",
    "-data",
    "-common",
    "-devel",
    "-libs",
    "-lib",
    "-fonts",
    "-font",
    "-theme",
    "-icons",
    "-icon-theme",
    "-wallpapers",
    "-i18n",
    "-l10n",
    "-locale",
    "-locales",
    "-lang",
    "-src",
    "-source",
    "-tests",
    "-test",
    "-firmware",
    "-dkms",
)
SKIP_WIN_SUBSTRS = (
    "vcredist",
    "dotnet.runtime",
    "dotnet.desktopruntime",
    "dotnet.sdk",
    "directx",
    "webview2",
    "windowsapp",
    "nvidia.",
    "intel.",
    "amd.",
    "realtek.",
    "driver",
    "redistributable",
    "languagepack",
    "nerd-fonts",
    "cascadia",
    "firacode",
    "jetbrainsmono",
    "font",
    "sdk",
    "visualstudio",
    "buildtools",
    "workload",
    "dotnet3",
    "dotnet4",
    "dotnet5",
    "dotnet6",
    "dotnet7",
    "dotnet8",
    "dotnet9",
    "sql20",
    ".extension",
    ".template",
    "kb2",
    "kb3",
    "kb4",
    "kb5",
)

FILE_LOCK = threading.Lock()
STOP_EVENT = threading.Event()


def safe_rmtree(path: Path) -> None:
    """Remove `path` completely even when extracted Arch/Windows archives contain read-only (0555) dirs."""
    if not path.exists():
        return

    def _fix_perm(func: Any, p: str, _exc: Any) -> None:
        try:
            parent = os.path.dirname(p)
            if parent:
                os.chmod(parent, 0o700)
            os.chmod(p, 0o700)
            func(p)
        except Exception:
            pass

    shutil.rmtree(path, onexc=_fix_perm)
    if path.exists():
        subprocess.run(
            ["chmod", "-R", "u+rwx", str(path)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False
        )
        shutil.rmtree(path, ignore_errors=True)


# ---------------------------------------------------------------------------
# Resource monitoring & ironclad guardrails
# ---------------------------------------------------------------------------


class ResourceGuard:
    def __init__(
        self,
        work_root: Path,
        min_free_gb: float = 14.0,
        min_tmp_gb: float = 1.5,
        min_avail_ram_mb: int = 2048,
        max_load: float = 6.0,
    ) -> None:
        self.work_root = work_root
        self.min_free_bytes = int(min_free_gb * 1024**3)
        self.min_tmp_bytes = int(min_tmp_gb * 1024**3)
        self.min_avail_ram_mb = min_avail_ram_mb
        self.max_load = max_load

    @staticmethod
    def mem_avail_mb() -> int:
        try:
            for line in Path("/proc/meminfo").read_text().splitlines():
                if line.startswith("MemAvailable:"):
                    return int(line.split()[1]) // 1024
        except Exception:
            pass
        return 4096

    @staticmethod
    def load1() -> float:
        try:
            return os.getloadavg()[0]
        except Exception:
            return 0.0

    def disk_free(self, path: str) -> int:
        return shutil.disk_usage(path).free

    def wait_until_safe(self) -> bool:
        """Block briefly for RAM/CPU pressure; return False only if disk floor is breached."""
        for attempt in range(8):
            if STOP_EVENT.is_set():
                return False
            root_free = self.disk_free("/")
            tmp_free = self.disk_free("/tmp")
            if root_free < self.min_free_bytes or tmp_free < self.min_tmp_bytes:
                self.emergency_reclaim()
                root_free = self.disk_free("/")
                tmp_free = self.disk_free("/tmp")
                if root_free < self.min_free_bytes or tmp_free < self.min_tmp_bytes:
                    print(
                        f"[GUARD] Disk floor hit (/ free={root_free / 1024**3:.1f} GiB, "
                        f"/tmp free={tmp_free / 1024**3:.1f} GiB) — halting safely!",
                        file=sys.stderr,
                        flush=True,
                    )
                    STOP_EVENT.set()
                    return False
            avail_mb = self.mem_avail_mb()
            load = self.load1()
            if avail_mb >= self.min_avail_ram_mb and load <= self.max_load:
                return True
            if attempt == 3 and avail_mb < self.min_avail_ram_mb:
                self.emergency_reclaim()
            time.sleep(2.0)
        return self.mem_avail_mb() >= (self.min_avail_ram_mb * 3 // 4)

    def emergency_reclaim(self) -> None:
        # Remove any orphaned job directories older than 90s under work_root and stale /tmp unpack dirs.
        now = time.time()
        uid = os.getuid()
        try:
            for wdir in self.work_root.glob("w*"):
                for jdir in wdir.glob("job_*"):
                    try:
                        if now - jdir.stat().st_mtime > 90:
                            safe_rmtree(jdir)
                    except Exception:
                        pass
            for pat in ("appimage_extracted_*", "_MEI*"):
                for tp in Path("/tmp").glob(pat):
                    try:
                        st = tp.stat()
                        if st.st_uid == uid and now - st.st_mtime > 90:
                            safe_rmtree(tp)
                    except Exception:
                        pass
        except Exception:
            pass


# ---------------------------------------------------------------------------
# Pure-Python PNG interior pixel analyzer (zero PIL/numpy dependencies)
# ---------------------------------------------------------------------------


def _paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def analyze_png_region(png_path: Path, x: int = 0, y: int = 0, w: int = 0, h: int = 0) -> tuple[float, float, str]:
    """Return (stddev, edge_density, defect) over the client interior of a PNG."""
    try:
        from PIL import Image

        with Image.open(png_path) as im:
            img_w, img_h = im.size
            if img_w <= 0 or img_h <= 0:
                return 0.0, 0.0, "png_unsupported"
            rx0 = max(0, x)
            ry0 = max(0, y)
            rx1 = min(img_w, x + w) if w > 0 else img_w
            ry1 = min(img_h, y + h) if h > 0 else img_h
            ins_x = max(4, (rx1 - rx0) // 10)
            ins_y = max(4, (ry1 - ry0) // 10)
            if (rx1 - rx0) > 2 * ins_x + 8:
                rx0 += ins_x
                rx1 -= ins_x
            if (ry1 - ry0) > 2 * ins_y + 8:
                ry0 += ins_y
                ry1 -= ins_y
            crop = im.crop((rx0, ry0, rx1, ry1)).convert("L")
            cw, ch = crop.size
            if cw < 4 or ch < 4:
                return 0.0, 0.0, "png_too_small"
            sample = crop.resize((min(48, cw), min(48, ch)), Image.Resampling.NEAREST)
            sw, sh = sample.size
            px = list(sample.tobytes())
        n = len(px)
        if n < 8:
            return 0.0, 0.0, "png_too_small"
        mean = sum(px) / n
        var = sum((v - mean) ** 2 for v in px) / n
        std = math.sqrt(var)
        edges = 0
        total_pairs = 0
        for row_i in range(sh):
            off = row_i * sw
            for col_i in range(1, sw):
                total_pairs += 1
                if abs(px[off + col_i] - px[off + col_i - 1]) >= 12:
                    edges += 1
        edge_ratio = (edges / total_pairs) if total_pairs else 0.0
        if std < 0.8:
            if mean < 8.0:
                return std, edge_ratio, "blank_black"
            if mean > 248.0:
                return std, edge_ratio, "blank_white"
            return std, edge_ratio, "blank_solid"
        return std, edge_ratio, ""
    except ImportError:
        pass
    except Exception:
        return 0.0, 0.0, "png_unreadable"

    try:
        raw = png_path.read_bytes()
    except Exception:
        return 0.0, 0.0, "png_unreadable"
    if len(raw) < 64 or not raw.startswith(PNG_SIG):
        return 0.0, 0.0, "png_invalid"
    pos = 8
    img_w = img_h = bit_depth = color_type = 0
    idat = bytearray()
    while pos + 8 <= len(raw):
        ln = struct.unpack(">I", raw[pos : pos + 4])[0]
        ctype = raw[pos + 4 : pos + 8]
        chunk = raw[pos + 8 : pos + 8 + ln]
        pos += 12 + ln
        if ctype == b"IHDR" and len(chunk) >= 13:
            img_w, img_h, bit_depth, color_type = struct.unpack(">IIBB", chunk[:10])
        elif ctype == b"IDAT":
            idat.extend(chunk)
        elif ctype == b"IEND":
            break
    if bit_depth != 8 or color_type not in (2, 6) or img_w <= 0 or img_h <= 0:
        return 0.0, 0.0, "png_unsupported"
    bpp = 4 if color_type == 6 else 3
    stride = img_w * bpp
    try:
        data = zlib.decompress(bytes(idat))
    except Exception:
        return 0.0, 0.0, "png_zlib_error"
    if len(data) < img_h * (stride + 1):
        return 0.0, 0.0, "png_truncated"

    # Reconstruct only rows in [ry0, ry1]
    rx0 = max(0, x)
    ry0 = max(0, y)
    rx1 = min(img_w, x + w) if w > 0 else img_w
    ry1 = min(img_h, y + h) if h > 0 else img_h
    # Inset 10% to inspect client interior (avoiding window borders/titlebars)
    ins_x = max(4, (rx1 - rx0) // 10)
    ins_y = max(4, (ry1 - ry0) // 10)
    if (rx1 - rx0) > 2 * ins_x + 8:
        rx0 += ins_x
        rx1 -= ins_x
    if (ry1 - ry0) > 2 * ins_y + 8:
        ry0 += ins_y
        ry1 -= ins_y

    prev = bytearray(stride)
    rows: list[bytearray] = []
    for row_idx in range(ry1):
        base = row_idx * (stride + 1)
        ftype = data[base]
        cur = bytearray(data[base + 1 : base + 1 + stride])
        if ftype == 1:
            for i in range(bpp, stride):
                cur[i] = (cur[i] + cur[i - bpp]) & 0xFF
        elif ftype == 2:
            for i in range(stride):
                cur[i] = (cur[i] + prev[i]) & 0xFF
        elif ftype == 3:
            for i in range(stride):
                a = cur[i - bpp] if i >= bpp else 0
                cur[i] = (cur[i] + ((a + prev[i]) >> 1)) & 0xFF
        elif ftype == 4:
            for i in range(stride):
                a = cur[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                cur[i] = (cur[i] + _paeth(a, b, c)) & 0xFF
        prev = cur
        if row_idx >= ry0:
            rows.append(cur)

    step_y = max(1, len(rows) // 48)
    step_x = max(1, (rx1 - rx0) // 48)
    lumas: list[float] = []
    edges = 0
    total_pairs = 0
    for r_i in range(0, len(rows), step_y):
        row = rows[r_i]
        prev_l = None
        for c_i in range(rx0, rx1, step_x):
            off = c_i * bpp
            lum = 0.299 * row[off] + 0.587 * row[off + 1] + 0.114 * row[off + 2]
            lumas.append(lum)
            if prev_l is not None:
                total_pairs += 1
                if abs(lum - prev_l) >= 12.0:
                    edges += 1
            prev_l = lum
    if len(lumas) < 8:
        return 0.0, 0.0, "png_too_small"
    mean = sum(lumas) / len(lumas)
    var = sum((v - mean) ** 2 for v in lumas) / len(lumas)
    std = math.sqrt(var)
    edge_ratio = (edges / total_pairs) if total_pairs else 0.0
    if std < 0.8:
        if mean < 8.0:
            return std, edge_ratio, "blank_black"
        if mean > 248.0:
            return std, edge_ratio, "blank_white"
        return std, edge_ratio, "blank_solid"
    return std, edge_ratio, ""


# ---------------------------------------------------------------------------
# Isolated headless Wayland GPU compositor & Btrfs CoW Wine prefix manager
# ---------------------------------------------------------------------------


class HeadlessComp:
    def __init__(self, worker_dir: Path, worker_id: int) -> None:
        self.worker_dir = worker_dir
        self.worker_id = worker_id
        self.rt_dir = worker_dir / "run"
        self.sock_name = f"wayland-fleet-w{worker_id}"
        self.ipc_path = self.rt_dir / "neodesk-comp.sock"
        self.ev_path = self.rt_dir / "neodesk-comp-events.sock"
        self.proc: subprocess.Popen[bytes] | None = None
        self.x11_display: str | None = None

    def _detect_child_xwayland(self) -> str | None:
        if self.proc is None:
            return None
        pid_str = str(self.proc.pid)
        try:
            out = subprocess.check_output(["ps", "-eo", "ppid=,args="], text=True, timeout=3)
            for ln in out.splitlines():
                parts = ln.strip().split(None, 1)
                if len(parts) == 2 and parts[0] == pid_str and "Xwayland" in parts[1]:
                    m = re.search(r"Xwayland\s+(:\d+)", parts[1])
                    if m:
                        return m.group(1)
        except Exception:
            pass
        return None

    def ensure_running(self) -> None:
        if self.proc is not None and self.proc.poll() is None and (self.rt_dir / self.sock_name).exists():
            if not self.x11_display:
                self.x11_display = self._detect_child_xwayland()
            return
        self.stop()
        if self.rt_dir.exists():
            shutil.rmtree(self.rt_dir, ignore_errors=True)
        self.rt_dir.mkdir(parents=True, exist_ok=True)
        os.chmod(self.rt_dir, 0o700)
        env = os.environ.copy()
        env["XDG_RUNTIME_DIR"] = str(self.rt_dir)
        env["NEODESK_HEADLESS_GPU"] = "1"
        env["NEODESK_HEADLESS_XWAYLAND"] = "1"
        for k in (
            "WAYLAND_DISPLAY",
            "DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "DBUS_SESSION_BUS_PID",
            "XDG_SESSION_ID",
            "NEODESK_COMP_SOCKET",
            "NEODESK_COMP_EVENTS_SOCKET",
        ):
            env.pop(k, None)
        self.x11_display = None
        self.proc = subprocess.Popen(
            [
                COMP_BIN,
                "--headless",
                "--quiet",
                "--width",
                "1280",
                "--height",
                "800",
                "--socket",
                self.sock_name,
                "--ipc-socket",
                str(self.ipc_path),
                "--events-socket",
                str(self.ev_path),
            ],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        for _ in range(60):
            if (self.rt_dir / self.sock_name).exists() and self.ipc_path.exists():
                for _ in range(15):
                    self.x11_display = self._detect_child_xwayland()
                    if self.x11_display:
                        break
                    time.sleep(0.1)
                return
            time.sleep(0.1)
        msg = f"neodesk-comp --headless failed to start for worker {self.worker_id}"
        raise RuntimeError(msg)

    def env(self, allow_x11: bool = False) -> dict[str, str]:
        e = os.environ.copy()
        e["XDG_RUNTIME_DIR"] = str(self.rt_dir)
        e["WAYLAND_DISPLAY"] = self.sock_name
        e["NEODESK_COMP_SOCKET"] = str(self.ipc_path)
        e["NEODESK_COMP_EVENTS_SOCKET"] = str(self.ev_path)
        # Never leak the host's live D-Bus / systemd --user session into certified apps
        # (prevents apps calling dbus-update-activation-environment from poisoning the live desktop).
        for k in ("DBUS_SESSION_BUS_ADDRESS", "DBUS_SESSION_BUS_PID", "XDG_SESSION_ID"):
            e.pop(k, None)
        if allow_x11 and self.x11_display:
            e["DISPLAY"] = self.x11_display
            e["GDK_BACKEND"] = "wayland,x11"
            e["QT_QPA_PLATFORM"] = "wayland;xcb"
            e["SDL_VIDEODRIVER"] = "wayland,x11"
            e["ELECTRON_OZONE_PLATFORM_HINT"] = "auto"
        else:
            e.pop("DISPLAY", None)
            e["GDK_BACKEND"] = "wayland"
            e["QT_QPA_PLATFORM"] = "wayland"
            e["SDL_VIDEODRIVER"] = "wayland"
            e["ELECTRON_OZONE_PLATFORM_HINT"] = "wayland"
        e["MOZ_ENABLE_WAYLAND"] = "1"
        e["QTWEBENGINE_DISABLE_SANDBOX"] = "1"
        return e

    def windows(self) -> list[dict[str, Any]]:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.settimeout(1.5)
            s.connect(str(self.ipc_path))
            s.sendall(b'{"cmd":"windows"}\n')
            data = b""
            while not data.endswith(b"\n"):
                chunk = s.recv(65536)
                if not chunk:
                    break
                data += chunk
            s.close()
            raw = json.loads(data.decode()).get("windows", [])
            return raw if isinstance(raw, list) else []
        except Exception:
            return []

    def capture(self, out_png: Path) -> bool:
        try:
            r = subprocess.run(
                [GRIM_BIN, str(out_png)],
                env=self.env(),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=6,
                check=False,
            )
            return r.returncode == 0 and out_png.exists() and out_png.stat().st_size > 200
        except Exception:
            return False

    def stop(self) -> None:
        # Kill any lingering client window PIDs still attached to this headless compositor first
        for w in self.windows():
            pid = w.get("pid")
            if isinstance(pid, int) and pid > 1 and pid != os.getpid():
                try:
                    os.kill(pid, signal.SIGKILL)
                except Exception:
                    pass
        if self.proc is not None:
            try:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGKILL)
            except Exception:
                pass
            try:
                self.proc.wait(timeout=3)
            except Exception:
                pass
            self.proc = None


class PrefixTemplate:
    """One pre-initialized clean Wine prefix cloned per app via Btrfs CoW (`cp -a --reflink=auto`)."""

    def __init__(self, work_root: Path) -> None:
        self.base_dir = work_root / "base-pfx"
        self._lock = threading.Lock()
        self._ready = False

    def ensure_ready(self) -> None:
        with self._lock:
            if self._ready and (self.base_dir / "system.reg").exists():
                return
            if self.base_dir.exists():
                shutil.rmtree(self.base_dir, ignore_errors=True)
            self.base_dir.mkdir(parents=True, exist_ok=True)
            env = os.environ.copy()
            env["WINEPREFIX"] = str(self.base_dir)
            env["WINEDEBUG"] = "-all"
            env["DISPLAY"] = ""
            env.pop("WAYLAND_DISPLAY", None)
            subprocess.run(
                [WINE_BIN, "wineboot", "-u"],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=90,
                check=False,
            )
            subprocess.run(
                [WINESERVER_BIN, "-w"],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=30,
                check=False,
            )
            subprocess.run(
                [WINESERVER_BIN, "-k"],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=10,
                check=False,
            )
            # Stage DXVK 64-bit DLLs into base template so every CoW clone gets Vulkan D3D11/DXGI instantly
            dxvk_dir = Path("/usr/lib/wine/dxvk/x86_64-windows")
            sys32 = self.base_dir / "drive_c" / "windows" / "system32"
            if dxvk_dir.is_dir() and sys32.is_dir():
                for dll in ("dxgi.dll", "d3d11.dll", "d3d10core.dll", "d3d9.dll"):
                    src = dxvk_dir / dll
                    if src.is_file():
                        shutil.copy2(src, sys32 / dll)
            self._ready = True

    def clone_to(self, dest: Path) -> None:
        self.ensure_ready()
        if dest.exists():
            shutil.rmtree(dest, ignore_errors=True)
        subprocess.run(
            ["cp", "-a", "--reflink=auto", str(self.base_dir), str(dest)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=30,
            check=True,
        )


# ---------------------------------------------------------------------------
# Process & download helpers
# ---------------------------------------------------------------------------


def kill_proc_tree(proc: subprocess.Popen[Any] | None) -> None:
    if proc is None:
        return
    try:
        os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass
    try:
        proc.wait(timeout=3)
    except Exception:
        pass


def kill_wineserver(pfx: Path) -> None:
    try:
        env = os.environ.copy()
        env["WINEPREFIX"] = str(pfx)
        subprocess.run(
            [WINESERVER_BIN, "-k"],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5,
            check=False,
        )
    except Exception:
        pass


def download_file(url: str, dest: Path, max_mb: int = 120, timeout: int = 35) -> tuple[bool, str]:
    try:
        req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            cl = resp.headers.get("Content-Length")
            if cl and cl.isdigit() and int(cl) > max_mb * 1024 * 1024:
                return False, f"too_large:{int(cl) // (1024 * 1024)}MB"
            total = 0
            limit = max_mb * 1024 * 1024
            with open(dest, "wb") as fh:
                while True:
                    chunk = resp.read(131072)
                    if not chunk:
                        break
                    total += len(chunk)
                    if total > limit:
                        return False, f"too_large:>{max_mb}MB"
                    fh.write(chunk)
        return True, ""
    except Exception as exc:
        return False, f"dl_err:{type(exc).__name__}"


def detect_pe_subsystem(exe: Path) -> str:
    """Return 'gui', 'cli', or 'unknown' by reading the PE OptionalHeader Subsystem field."""
    try:
        with open(exe, "rb") as f:
            hdr = f.read(4096)
        if len(hdr) < 64 or hdr[:2] != b"MZ":
            return "unknown"
        pe_off = struct.unpack_from("<I", hdr, 0x3C)[0]
        if pe_off + 96 > len(hdr) or hdr[pe_off : pe_off + 4] != b"PE\0\0":
            return "unknown"
        magic = struct.unpack_from("<H", hdr, pe_off + 24)[0]
        if magic not in (0x10B, 0x20B):
            return "unknown"
        subsys = struct.unpack_from("<H", hdr, pe_off + 24 + 68)[0]
        if subsys == 2:
            return "gui"
        if subsys == 3:
            return "cli"
    except Exception:
        pass
    return "unknown"


def detect_toolkits(app_dir: Path, is_windows: bool = True) -> list[str]:
    found: set[str] = set()
    try:
        names = {p.name.lower() for p in app_dir.rglob("*") if p.is_file()}
    except Exception:
        names = set()
    if is_windows:
        if any("qt6" in n for n in names):
            found.add("Qt6")
        elif any("qt5" in n for n in names):
            found.add("Qt5")
        if any(n in ("electron.exe", "chrome_elf.dll", "libcef.dll", "v8_context_snapshot.bin") for n in names):
            found.add("Electron/Chromium")
        if any("webview2" in n for n in names):
            found.add("WebView2/Tauri")
        if any("sdl2" in n or "sdl3" in n for n in names):
            found.add("SDL")
        if any("flutter" in n for n in names):
            found.add("Flutter")
        if any("unityplayer" in n for n in names):
            found.add("Unity")
        if any("gtk" in n for n in names):
            found.add("GTK")
        if any("clr" in n or "coreclr" in n or n.endswith(".runtimeconfig.json") for n in names):
            found.add(".NET")
        if any(n in ("jvm.dll", "javaw.exe") or n.endswith(".jar") for n in names):
            found.add("Java")
        if any("vulkan" in n or "d3d12" in n or "d3d11" in n or "opengl" in n for n in names):
            found.add("3D/GPU")
        if not found:
            found.add("Win32")
    else:
        found.add("Native Wayland")
    return sorted(found)


def has_crash_marker(text: str) -> bool:
    low = text.lower()
    return any(m in low for m in CRASH_MARKERS)


# ---------------------------------------------------------------------------
# Verification primitives (Real GUI Wayland render OR Real CLI execution)
# ---------------------------------------------------------------------------


def _win_key(w: dict[str, Any]) -> str:
    return str(w.get("address") or w.get("stable_id") or f"{w.get('pid')}:{w.get('title')}")


def verify_gui_process(
    comp: HeadlessComp,
    cmd: list[str],
    env: dict[str, str],
    cwd: Path | None,
    shot_path: Path,
    timeout_secs: float = 11.0,
) -> tuple[bool, str, str]:
    """Launch a real GUI app against `comp`, wait for mapped window >= 60x40, check pixels."""
    comp.ensure_running()
    # Guarantee a 100% empty compositor before every app so a leaked window can never poison subsequent apps!
    if comp.windows():
        comp.stop()
        comp.ensure_running()
    before_ids = {_win_key(w) for w in comp.windows()}

    def new_windows() -> list[dict[str, Any]]:
        return [w for w in comp.windows() if _win_key(w) not in before_ids]

    is_wine = cmd[0] == WINE_BIN
    log_path = shot_path.with_suffix(".log")
    # No pipes: a Windows program built with Electron ends with "open EBADF" when its output goes into one.
    with log_path.open("wb") as log:
        proc = subprocess.Popen(
            cmd,
            env={**env, "WINEDEBUG": window_proof.WINE_LOG} if is_wine else env,
            cwd=str(cwd) if cwd else None,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=log,
            start_new_session=True,
        )
    foreign = window_proof.programs_of_wine(Path(env["WINEPREFIX"])) if is_wine else set()
    zero_exit_grace_end: float | None = None
    try:
        deadline = time.monotonic() + timeout_secs
        while time.monotonic() < deadline:
            rc_now = proc.poll()
            if window_proof.judge(new_windows(), foreign, [])[1] != "no_window_of_its_own":
                windows = window_proof.settled(new_windows)
                shown = window_proof.messages(log_path.read_text(encoding="utf-8", errors="replace"))
                window, code = window_proof.judge(windows, foreign, shown)
                names = [window_proof.without_names(str(w.get("title", ""))) for w in windows]
                if window is None:
                    return False, code, f"{code}: windows {names}, messages {shown}"
                if not comp.capture(shot_path):
                    return False, "grim_capture_failed", "grim capture failed"
                wx, wy, ww, wh = (int(window.get(key, 0)) for key in ("x", "y", "width", "height"))
                std, edge, defect = analyze_png_region(shot_path, wx, wy, ww, wh)
                if defect:
                    return (
                        False,
                        f"ui_defect:{defect}",
                        f"Window {ww}x{wh} failed pixel check ({defect}, std={std:.2f})",
                    )
                title = window_proof.without_names(str(window.get("title", "")))
                return (
                    True,
                    "pass",
                    f"Opened its window ({ww}x{wh}, std={std:.2f}, edge={edge:.2f}), "
                    f"program {str(window.get('wm_class', ''))!r}, title {title!r}.",
                )
            if rc_now is not None:
                if rc_now != 0:
                    break
                # Clean rc=0 exit may be a fork/launcher stub handing off to a child window; give 2.5s grace!
                if zero_exit_grace_end is None:
                    zero_exit_grace_end = min(deadline, time.monotonic() + 2.5)
                elif time.monotonic() >= zero_exit_grace_end:
                    break
            time.sleep(0.25)
        if proc.poll() is not None and proc.returncode != 0:
            return False, "crash_before_window", f"Exited early rc={proc.returncode}"
        return False, "no_window_mapped", "No window of its own within the time limit"
    finally:
        kill_proc_tree(proc)
        # Also kill any detached child window PIDs mapped on this headless compositor
        for w in comp.windows():
            if _win_key(w) not in before_ids:
                pid = w.get("pid")
                if isinstance(pid, int) and pid > 1 and pid != os.getpid():
                    try:
                        os.kill(pid, signal.SIGKILL)
                    except Exception:
                        pass


def verify_cli_binary(
    cmd_base: list[str],
    env: dict[str, str],
    cwd: Path | None,
    probe_args: list[list[str]] | None = None,
    timeout_secs: float = 8.0,
) -> tuple[bool, list[str], str]:
    """Execute a real binary with safe CLI flags and verify clean non-empty output."""
    probes = probe_args or CLI_PROBES
    last_reason = "cli_no_output"
    for args in probes:
        proc = None
        try:
            proc = subprocess.Popen(
                cmd_base + args,
                env=env,
                cwd=str(cwd) if cwd else None,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                start_new_session=True,
            )
            out_b, err_b = proc.communicate(timeout=timeout_secs)
            rc = proc.returncode
            out = out_b.decode("utf-8", errors="replace").strip()
            err = err_b.decode("utf-8", errors="replace").strip()
            combined = f"{out}\n{err}".strip()
            if has_crash_marker(combined):
                last_reason = "cli_crash_seh"
                continue
            low = combined.lower()
            bad_cli = (
                "can't locate ",
                "modulenotfounderror",
                "no module named",
                "need to be root",
                "must be root",
                "permission denied",
                "command not found",
                "syntax error",
                "not a valid",
            )
            if rc != 0 and any(b in low for b in bad_cli):
                last_reason = "cli_runtime_error"
                continue
            # An error message shows at most that the program starts: ask in the next way instead.
            if is_error_text(combined):
                last_reason = "cli_error_text"
                continue
            if rc == 0 and len(combined) >= 2:
                snippet = re.sub(
                    r"[0-9a-fA-F]{32,}", lambda m: m.group(0)[:10], combined.splitlines()[0][:72].replace('"', "'")
                )
                return True, args, f"Bare-metal CLI verified (rc=0, args={args}, out='{snippet}')."
            if (
                rc in (1, 2)
                and len(combined) >= 8
                and any(tok in low for tok in ("usage:", "options:", "commands:", "version ", " --", " -h"))
            ):
                snippet = re.sub(
                    r"[0-9a-fA-F]{32,}", lambda m: m.group(0)[:10], combined.splitlines()[0][:72].replace('"', "'")
                )
                return True, args, f"Bare-metal CLI verified (rc={rc}, args={args}, out='{snippet}')."
        except subprocess.TimeoutExpired:
            kill_proc_tree(proc)
            last_reason = "cli_timeout"
        except Exception as exc:
            kill_proc_tree(proc)
            last_reason = f"cli_exc:{type(exc).__name__}"
    return False, [], last_reason


# ---------------------------------------------------------------------------
# Ecosystem Executors (Arch Native, Scoop, Winget, Chocolatey, Flathub)
# ---------------------------------------------------------------------------


def _extract_archive(archive: Path, out_dir: Path) -> bool:
    name = archive.name.lower()
    out_dir.mkdir(parents=True, exist_ok=True)
    try:
        if name.endswith((".zip", ".nupkg", ".msix")):
            with zipfile.ZipFile(archive, "r") as zf:
                zf.extractall(out_dir)
            return True
        if name.endswith((".7z", ".rar", ".cab")):
            r = subprocess.run(
                ["7z", "x", "-y", f"-o{out_dir}", str(archive)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=45,
                check=False,
            )
            return r.returncode == 0
        if name.endswith((".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar.zst")):
            r = subprocess.run(
                ["bsdtar", "-xf", str(archive), "-C", str(out_dir)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=45,
                check=False,
            )
            return r.returncode == 0
    except Exception:
        return False
    return False


def _arch_pkg_urls(pkg_name: str) -> list[str]:
    try:
        r = subprocess.run(
            ["pacman", "-Sddp", pkg_name],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=10,
            check=False,
        )
        if r.returncode != 0:
            return []
        return [ln.strip() for ln in r.stdout.splitlines() if ln.strip().startswith(("http://", "https://", "file://"))]
    except Exception:
        return []


def run_arch_native_recipe(
    recipe: dict[str, Any], comp: HeadlessComp, job_dir: Path, max_mb: int
) -> tuple[bool, str, dict[str, Any]]:
    """Zero-sudo isolated Arch package test: fetch official .pkg.tar.zst, extract, run real ELF!"""
    pkg_name = recipe["install"]["pkg_id"]
    urls = _arch_pkg_urls(pkg_name)
    if not urls:
        return False, "arch_url_not_found", recipe
    pkg_url = urls[-1]  # last URL is the target package itself
    pkg_file = job_dir / "pkg.tar.zst"
    if pkg_url.startswith("file://"):
        local_src = Path(urllib.parse.unquote(pkg_url[7:]))
        if not local_src.is_file():
            return False, "arch_local_cache_missing", recipe
        if local_src.stat().st_size > max_mb * 1024 * 1024:
            return False, "too_large", recipe
        shutil.copy2(local_src, pkg_file)
    else:
        ok, err = download_file(pkg_url, pkg_file, max_mb=max_mb, timeout=30)
        if not ok:
            return False, err, recipe

    root = job_dir / "root"
    root.mkdir(parents=True, exist_ok=True)
    r = subprocess.run(
        ["bsdtar", "-xf", str(pkg_file), "-C", str(root)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        timeout=30,
        check=False,
    )
    pkg_file.unlink(missing_ok=True)
    if r.returncode != 0:
        return False, "arch_extract_failed", recipe

    # Read version & description from .PKGINFO
    pkginfo = root / ".PKGINFO"
    if pkginfo.is_file():
        for ln in pkginfo.read_text(errors="replace").splitlines():
            if ln.startswith("pkgver = "):
                recipe["version"] = ln.split(" = ", 1)[1].strip()
            elif ln.startswith("pkgdesc = ") and not recipe.get("desc"):
                recipe["desc"] = ln.split(" = ", 1)[1].strip()

    bin_dir = root / "usr" / "bin"
    lib_dir = root / "usr" / "lib"
    share_dir = root / "usr" / "share"
    env = comp.env(allow_x11=True)
    env["PATH"] = f"{bin_dir}:{env.get('PATH', '/usr/bin')}"
    env["LD_LIBRARY_PATH"] = f"{lib_dir}:{env.get('LD_LIBRARY_PATH', '')}".rstrip(":")
    env["XDG_DATA_DIRS"] = f"{share_dir}:{env.get('XDG_DATA_DIRS', '/usr/share')}"
    py_paths = [str(p) for p in lib_dir.glob("python*/site-packages") if p.is_dir()]
    if py_paths:
        env["PYTHONPATH"] = ":".join(py_paths + ([env["PYTHONPATH"]] if env.get("PYTHONPATH") else []))
    perl_paths = [
        str(p)
        for p in (
            share_dir / "perl5" / "vendor_perl",
            share_dir / "perl5" / "core_perl",
            share_dir / pkg_name,
        )
        if p.is_dir()
    ]
    perl_paths.extend(str(p) for p in lib_dir.glob("perl5/*/vendor_perl") if p.is_dir())
    if perl_paths:
        env["PERL5LIB"] = ":".join(perl_paths + ([env["PERL5LIB"]] if env.get("PERL5LIB") else []))

    # Check if this package ships a .desktop GUI entry
    desktops = list((share_dir / "applications").glob("*.desktop")) if (share_dir / "applications").is_dir() else []
    gui_cmd: list[str] | None = None
    is_terminal_desktop = False
    for df in desktops:
        txt = df.read_text(errors="replace")
        if re.search(r"(?m)^NoDisplay\s*=\s*true", txt, re.IGNORECASE):
            continue
        if re.search(r"(?m)^Terminal\s*=\s*true", txt, re.IGNORECASE):
            is_terminal_desktop = True
            continue
        m = re.search(r"(?m)^Exec\s*=\s*(.+)$", txt)
        if m:
            raw_exec = re.sub(r"%[fFuUdDnNickvm]", "", m.group(1)).strip()
            parts = shlex.split(raw_exec)
            if parts:
                exe_name = Path(parts[0]).name
                cand = bin_dir / exe_name
                if cand.is_file() and os.access(cand, os.X_OK):
                    gui_cmd = [str(cand)] + parts[1:]
                    break

    # 1. If GUI app, verify real Wayland window render!
    if gui_cmd and not is_terminal_desktop:
        shot = job_dir / "shot.png"
        ok, _code, proof = verify_gui_process(comp, gui_cmd, env, root, shot, timeout_secs=10.0)
        if ok:
            recipe["kind"] = "gui"
            recipe["toolkits"] = ["Native Wayland"]
            recipe["launch"] = {
                "exe_rel": str(Path(gui_cmd[0]).relative_to(root)),
                "probe_type": "gui",
                "args": gui_cmd[1:],
            }
            return True, proof, recipe
        # Fall through to CLI check only if it exited because it requires args/display

    # 2. Find real executables in usr/bin/
    exes: list[Path] = []
    if recipe.get("launch", {}).get("exe_rel"):
        c = root / recipe["launch"]["exe_rel"]
        if c.is_file():
            exes.append(c)
    if bin_dir.is_dir():
        for p in sorted(bin_dir.iterdir()):
            if p.is_file() and os.access(p, os.X_OK) and not p.is_symlink():
                exes.append(p)
        for p in sorted(bin_dir.iterdir()):
            if p.is_symlink() and p.exists() and os.access(p, os.X_OK):
                exes.append(p)
    if not exes:
        return False, "arch_no_binaries", recipe

    # Try preferred binary matching pkg_name first
    exes.sort(key=lambda p: (0 if p.name.lower() == pkg_name.lower() else 1, len(p.name)))
    saved_args = recipe.get("launch", {}).get("cli_args")
    probes = [saved_args] + CLI_PROBES if isinstance(saved_args, list) and saved_args else CLI_PROBES
    for exe in exes[:4]:
        ok, used_args, proof = verify_cli_binary([str(exe)], env, root, probe_args=probes, timeout_secs=6.0)
        if ok:
            recipe["kind"] = "cli"
            recipe["toolkits"] = ["Native Linux ELF"]
            recipe["launch"] = {"exe_rel": str(exe.relative_to(root)), "probe_type": "cli", "cli_args": used_args}
            return True, proof, recipe
    return False, "arch_cli_failed", recipe


def _has_real_exe(root_dir: Path) -> bool:
    bad = ("unins", "setup", "elevat", "crashpad")
    return any(
        p.suffix.lower() == ".exe" and not any(b in p.name.lower() for b in bad) for p in root_dir.rglob("*.exe")
    )


def _unpack_windows_installer(dl_file: Path, app_root: Path, job_dir: Path) -> bool:
    """Fast zero-hang unpacker for Inno Setup, NSIS, Electron-builder ($PLUGINSDIR/app-64.7z), Squirrel (.nupkg), and MSI."""
    # 1. Try Inno Setup native extractor (0.1s reject on non-Inno, <1s clean unpack on Inno Setup!)
    inno_probe = job_dir / "inno_probe"
    try:
        r_inno = subprocess.run(
            ["innoextract", "--silent", "--extract", "--output-dir", str(inno_probe), str(dl_file)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=35,
            check=False,
        )
        if r_inno.returncode == 0 and inno_probe.is_dir():
            src_dir = (
                inno_probe / "app"
                if (inno_probe / "app").is_dir() and _has_real_exe(inno_probe / "app")
                else inno_probe
            )
            if _has_real_exe(src_dir):
                shutil.copytree(src_dir, app_root, dirs_exist_ok=True)
                return True
    except Exception:
        pass
    finally:
        safe_rmtree(inno_probe)

    # 2. Try 7z extraction (handles NSIS, 7z-SFX, WiX/MSI, Electron-builder, Squirrel)
    sfx_probe = job_dir / "sfx_probe"
    try:
        r7 = subprocess.run(
            ["7z", "x", "-y", f"-o{sfx_probe}", str(dl_file)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=35,
            check=False,
        )
        if r7.returncode == 0 and sfx_probe.is_dir():
            # Unwrap nested Electron-builder (`$PLUGINSDIR/app-64.7z`) or Squirrel (`*-full.nupkg`) bundles!
            nested = sorted(
                [
                    p
                    for p in sfx_probe.rglob("*")
                    if p.is_file()
                    and (
                        p.name.lower() in ("app-64.7z", "app-32.7z")
                        or p.name.lower().endswith(("-full.nupkg", ".nupkg"))
                    )
                ],
                key=lambda p: (0 if "64" in p.name else 1, -p.stat().st_size),
            )
            for inner in nested[:2]:
                if _extract_archive(inner, app_root) and _has_real_exe(app_root):
                    return True
            if _has_real_exe(sfx_probe):
                shutil.copytree(sfx_probe, app_root, dirs_exist_ok=True)
                return True
    except Exception:
        pass
    finally:
        safe_rmtree(sfx_probe)

    return False


_REUSABLE_PFX_USES: dict[str, int] = {}


def _get_reusable_pfx(worker_dir: Path, pfx_tpl: PrefixTemplate) -> Path:
    """Return a clean per-worker Wine prefix refreshed every 25 portable runs (eliminates Btrfs churn)."""
    pfx = worker_dir / "reusable_pfx"
    key = str(pfx)
    uses = _REUSABLE_PFX_USES.get(key, 0)
    if uses >= 25 or not (pfx / "system.reg").exists():
        kill_wineserver(pfx)
        safe_rmtree(pfx)
        pfx_tpl.clone_to(pfx)
        _REUSABLE_PFX_USES[key] = 1
    else:
        _REUSABLE_PFX_USES[key] = uses + 1
    return pfx


def run_windows_portable_or_installer(
    recipe: dict[str, Any],
    comp: HeadlessComp,
    pfx_tpl: PrefixTemplate,
    job_dir: Path,
    max_mb: int,
) -> tuple[bool, str, dict[str, Any]]:
    """Download/install a Windows app (Scoop / Winget / Choco) into an isolated prefix & verify real execution!"""
    inst = recipe["install"]
    url = inst.get("installer_url", "")
    if not url:
        return False, "no_installer_url", recipe

    hint_name = inst.get("filename_hint", "")
    ext = Path(hint_name).suffix.lower() if hint_name else Path(urllib.parse.urlparse(url).path).suffix.lower()
    if not ext or len(ext) > 8:
        ext = ".exe"
    # Never name the payload `installer.exe` because candidate discovery skips `*installer*` helpers!
    dl_file = job_dir / f"payload_dl{ext}"
    ok, err = download_file(url, dl_file, max_mb=max_mb, timeout=45)
    if not ok:
        return False, err, recipe

    pfx: Path | None = None
    try:
        app_root = job_dir / "neodesk_app"
        app_root.mkdir(parents=True, exist_ok=True)
        inst_type = inst.get("installer_type", "").lower()
        needs_silent_install = False

        if ext in (".zip", ".7z", ".rar", ".tar.gz", ".tgz", ".tar.xz", ".nupkg", ".msix") or inst_type in (
            "zip",
            "portable_archive",
        ):
            if not _extract_archive(dl_file, app_root):
                return False, "extract_failed", recipe
            # Unwrap single nested archive or installer inside a zip bundle if no top-level EXEs exist yet
            if not _has_real_exe(app_root):
                inner_bins = sorted(
                    [
                        p
                        for p in app_root.rglob("*")
                        if p.is_file() and p.suffix.lower() in (".exe", ".msi", ".7z", ".zip", ".nupkg")
                    ],
                    key=lambda p: -p.stat().st_size,
                )
                for ib in inner_bins[:2]:
                    if ib.suffix.lower() in (".7z", ".zip", ".nupkg"):
                        _extract_archive(ib, app_root)
                    else:
                        _unpack_windows_installer(ib, app_root, job_dir)
                    if _has_real_exe(app_root):
                        break
        elif inst_type == "portable_exe" or (inst.get("method") == "scoop" and ext == ".exe"):
            # Scoop `.exe` payloads may be portable EXEs OR Inno/NSIS/Electron-builder installers!
            unpacked = _unpack_windows_installer(dl_file, app_root, job_dir)
            if not unpacked:
                exe_name = inst.get("exe_name") or (
                    Path(hint_name).name
                    if hint_name.lower().endswith(".exe")
                    else f"{re.sub(r'[^a-zA-Z0-9_-]', '', recipe['name']) or 'app'}.exe"
                )
                shutil.copy2(dl_file, app_root / exe_name)
        else:
            # First try fast native unpack (Inno Setup / NSIS / Electron-builder / MSI) with ZERO Wine prefix churn!
            unpacked = _unpack_windows_installer(dl_file, app_root, job_dir)
            if not unpacked:
                needs_silent_install = True

        if needs_silent_install:
            # True silent installer gets a fresh disposable CoW prefix clone
            pfx = job_dir / "pfx"
            pfx_tpl.clone_to(pfx)
            env = comp.env()
            env["WINEPREFIX"] = str(pfx)
            env["WINEDEBUG"] = "-all"
            env["WINEDLLOVERRIDES"] = "dxgi,d3d11,d3d10core,d3d9=n,b;winemenubuilder.exe=d"
            user_name = os.environ.get("USER", "randy")
            pf_dirs = [
                pfx / "drive_c" / "Program Files",
                pfx / "drive_c" / "Program Files (x86)",
                pfx / "drive_c" / "ProgramData",
                pfx / "drive_c" / "users" / user_name / "AppData" / "Local",
                pfx / "drive_c" / "users" / user_name / "AppData" / "Roaming",
            ]
            before_exes: set[Path] = set()
            for d in pf_dirs:
                if d.is_dir():
                    before_exes.update(d.rglob("*.exe"))
            silent = inst.get("silent_args") or (
                ["/qn", "/norestart"] if ext == ".msi" else ["/S", "/VERYSILENT", "/NORESTART"]
            )
            if ext == ".msi":
                icmd = [WINE_BIN, "msiexec", "/i", str(dl_file)] + silent
            else:
                icmd = [WINE_BIN, str(dl_file)] + silent
            iproc = subprocess.Popen(
                icmd,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            try:
                iproc.wait(timeout=38)
            except subprocess.TimeoutExpired:
                kill_proc_tree(iproc)
                return False, "install_timeout", recipe
            after_exes: list[Path] = []
            for d in pf_dirs:
                if d.is_dir():
                    for p in d.rglob("*.exe"):
                        if p not in before_exes and "unins" not in p.name.lower() and "setup" not in p.name.lower():
                            after_exes.append(p)
            if after_exes:
                app_root = after_exes[0].parent
            elif ext == ".exe" and detect_pe_subsystem(dl_file) in ("gui", "cli"):
                shutil.copy2(dl_file, app_root / dl_file.name)
            else:
                return False, "install_no_exe", recipe

        dl_file.unlink(missing_ok=True)

        # Pick target EXE BEFORE acquiring reusable prefix (zero Wine overhead if no_exe_found!)
        candidates: list[Path] = []
        saved_rel = recipe.get("launch", {}).get("exe_rel")
        if saved_rel:
            probe_paths = [app_root / saved_rel]
            if pfx is not None:
                probe_paths.insert(0, pfx / "drive_c" / saved_rel)
            for p in probe_paths:
                if p.is_file():
                    candidates.append(p)
        if not candidates:
            all_exes = [
                p
                for p in app_root.rglob("*.exe")
                if not any(
                    bad in p.name.lower() for bad in ("unins", "crashpad", "elevat", "update", "helper", "installer")
                )
            ]
            # Prefer GUI executables first, then matching app name
            slug = re.sub(r"[^a-z0-9]", "", recipe["name"].lower())
            all_exes.sort(
                key=lambda p: (
                    0 if detect_pe_subsystem(p) == "gui" else 1,
                    0 if slug and slug in re.sub(r"[^a-z0-9]", "", p.stem.lower()) else 1,
                    len(p.parts),
                )
            )
            candidates = all_exes[:3]

        if not candidates:
            return False, "no_exe_found", recipe

        if pfx is None:
            pfx = _get_reusable_pfx(job_dir.parent, pfx_tpl)
            env = comp.env()
            env["WINEPREFIX"] = str(pfx)
            env["WINEDEBUG"] = "-all"
            env["WINEDLLOVERRIDES"] = "dxgi,d3d11,d3d10core,d3d9=n,b;winemenubuilder.exe=d"
        else:
            env = comp.env()
            env["WINEPREFIX"] = str(pfx)
            env["WINEDEBUG"] = "-all"
            env["WINEDLLOVERRIDES"] = "dxgi,d3d11,d3d10core,d3d9=n,b;winemenubuilder.exe=d"

        toolkits = detect_toolkits(app_root, is_windows=True)
        recipe["toolkits"] = toolkits
        for exe in candidates:
            subsys = detect_pe_subsystem(exe)
            rel = (
                str(exe.relative_to(app_root))
                if exe.is_relative_to(app_root)
                else str(exe.relative_to(pfx / "drive_c"))
            )
            if subsys == "gui" or recipe.get("launch", {}).get("probe_type") == "gui":
                shot = job_dir / "shot.png"
                ok, code, proof = verify_gui_process(
                    comp, [WINE_BIN, str(exe)], env, exe.parent, shot, timeout_secs=13.0
                )
                if ok:
                    recipe["kind"] = "gui"
                    recipe["launch"] = {"exe_rel": rel, "probe_type": "gui", "args": []}
                    return True, proof, recipe
                if subsys == "gui":
                    return False, code, recipe
            else:
                saved_args = recipe.get("launch", {}).get("cli_args")
                probes = (
                    [saved_args] + WIN_CLI_PROBES if isinstance(saved_args, list) and saved_args else WIN_CLI_PROBES
                )
                ok, used_args, proof = verify_cli_binary(
                    [WINE_BIN, str(exe)], env, exe.parent, probe_args=probes, timeout_secs=9.0
                )
                if ok:
                    recipe["kind"] = "cli"
                    recipe["launch"] = {"exe_rel": rel, "probe_type": "cli", "cli_args": used_args}
                    return True, proof, recipe
        return False, "win_verify_failed", recipe
    finally:
        if pfx is not None:
            kill_wineserver(pfx)


def run_flathub_recipe(recipe: dict[str, Any], comp: HeadlessComp, job_dir: Path) -> tuple[bool, str, dict[str, Any]]:
    app_id = recipe["install"]["pkg_id"]
    try:
        r = subprocess.run(
            ["flatpak", "install", "--user", "-y", "--noninteractive", "flathub", app_id],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            timeout=120,
            check=False,
        )
        if r.returncode != 0:
            return False, "flatpak_install_failed", recipe
        shot = job_dir / "shot.png"
        f_env = comp.env(allow_x11=True)
        f_cmd = [
            "flatpak",
            "run",
            "--socket=wayland",
            "--socket=x11",
            "--env=GDK_BACKEND=wayland,x11",
            "--env=QT_QPA_PLATFORM=wayland;xcb",
            "--env=SDL_VIDEODRIVER=wayland,x11",
            "--env=ELECTRON_OZONE_PLATFORM_HINT=auto",
            "--env=MOZ_ENABLE_WAYLAND=1",
            app_id,
        ]
        ok, code, proof = verify_gui_process(
            comp,
            f_cmd,
            f_env,
            None,
            shot,
            timeout_secs=14.0,
        )
        if ok:
            recipe["kind"] = "gui"
            recipe["toolkits"] = ["Flatpak Wayland"]
            recipe["launch"] = {"probe_type": "gui", "args": []}
            return True, proof, recipe
        return False, code, recipe
    except subprocess.TimeoutExpired:
        return False, "flatpak_install_timeout", recipe
    except Exception as exc:
        return False, f"flatpak_exc:{type(exc).__name__}", recipe
    finally:
        try:
            subprocess.run(
                ["flatpak", "kill", app_id],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=10,
                check=False,
            )
            subprocess.run(
                ["flatpak", "uninstall", "--user", "-y", "--noninteractive", "--delete-data", app_id],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=30,
                check=False,
            )
        except Exception:
            pass


# ---------------------------------------------------------------------------
# Catalog discovery providers (Scoop, Winget, Arch Native, Flathub, Choco)
# ---------------------------------------------------------------------------


def discover_scoop_candidates(work_root: Path, already: set[str], limit: int, offset: int = 0) -> list[dict[str, Any]]:
    buckets_dir = work_root / "scoop-buckets"
    buckets_dir.mkdir(parents=True, exist_ok=True)
    bucket_repos = [
        ("scoop-extras", "https://github.com/ScoopInstaller/Extras.git"),
        ("scoop-nirsoft", "https://github.com/ScoopInstaller/Nirsoft.git"),
        ("scoop-games", "https://github.com/Calinou/scoop-games.git"),
        ("scoop-sysinternals", "https://github.com/niheaven/scoop-sysinternals.git"),
        ("scoop-dorado", "https://github.com/chawyehsu/dorado.git"),
        ("scoop-nonportable", "https://github.com/ScoopInstaller/Nonportable.git"),
        ("scoop-main", "https://github.com/ScoopInstaller/Main.git"),
        ("scoop-versions", "https://github.com/ScoopInstaller/Versions.git"),
        ("scoop-java", "https://github.com/ScoopInstaller/Java.git"),
        ("scoop-php", "https://github.com/ScoopInstaller/PHP.git"),
        ("scoop-lemon", "https://github.com/hoilc/scoop-lemon.git"),
        ("scoop-apps", "https://github.com/kkzzhizhou/scoop-apps.git"),
        ("scoop-dev-tools", "https://github.com/anderlli0053/DEV-tools.git"),
        ("scoop-trl-nonportable", "https://github.com/TheRandomLabs/scoop-nonportable.git"),
        ("scoop-master", "https://github.com/okibcn/ScoopMaster.git"),
        ("scoop-ash258", "https://github.com/Ash258/Scoop-Ash258.git"),
        ("scoop-echo", "https://github.com/echoiron/echo-scoop.git"),
    ]
    out: list[dict[str, Any]] = []
    skipped = 0
    for source, repo in bucket_repos:
        if len(out) >= limit:
            break
        bdir = buckets_dir / source
        if not (bdir / "bucket").is_dir():
            subprocess.run(
                ["git", "clone", "--depth=1", repo, str(bdir)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=90,
                check=False,
            )
        bpath = bdir / "bucket"
        if not bpath.is_dir():
            continue
        for mf in sorted(bpath.glob("*.json")):
            if len(out) >= limit:
                break
            slug = mf.stem
            rid = f"{source}:{slug}"
            if rid in already or any(s in slug.lower() for s in SKIP_WIN_SUBSTRS):
                continue
            try:
                m = json.loads(mf.read_text(errors="replace"))
            except Exception:
                continue
            arch = m.get("architecture", {})
            url_val = (arch.get("64bit") or arch.get("32bit") or m).get("url")
            if isinstance(url_val, list):
                url_val = url_val[0] if url_val else ""
            if not isinstance(url_val, str) or not url_val.startswith(("http://", "https://")):
                continue
            if skipped < offset:
                skipped += 1
                continue
            if "#" in url_val:
                url_clean, frag = url_val.split("#", 1)
                filename_hint = frag.lstrip("/")
            else:
                url_clean, filename_hint = url_val, ""
            check_name = (filename_hint or url_clean).lower()
            has_shortcuts = bool(m.get("shortcuts") or (arch.get("64bit") or {}).get("shortcuts"))
            out.append(
                {
                    "id": rid,
                    "name": slug.replace("-", " ").title(),
                    "version": str(m.get("version") or "latest"),
                    "platform": "Windows",
                    "source": source,
                    "category": "Gaming & Emulators" if source == "scoop-games" else "System & Utilities",
                    "kind": "gui" if has_shortcuts else "cli",
                    "install": {
                        "method": "scoop",
                        "pkg_id": slug,
                        "installer_url": url_clean,
                        "filename_hint": filename_hint,
                        "installer_type": "portable_archive"
                        if check_name.endswith((".zip", ".7z", ".tar.gz", ".tar.xz", ".rar", ".cab"))
                        else ("msi" if check_name.endswith(".msi") else "portable_exe"),
                    },
                    "launch": {"probe_type": "gui" if has_shortcuts else "cli"},
                    "toolkits": ["Win32"],
                }
            )
    return out


def _winget_manifest_info(pkg_id: str, latest_version: str = "") -> dict[str, Any] | None:
    """Resolve official installer URL + silent args directly from raw.githubusercontent.com (zero API rate limit)."""
    parts = pkg_id.split(".")
    if len(parts) < 2:
        return None
    first = parts[0][0].lower()
    rel = f"manifests/{first}/{'/'.join(parts)}"
    ver = latest_version.strip()
    yml = ""
    if ver:
        ver_q = urllib.parse.quote(ver, safe="")
        for suffix in (f"{pkg_id}.installer.yaml", f"{pkg_id}.yaml"):
            suf_q = urllib.parse.quote(suffix, safe="")
            for base in (
                "https://cdn.jsdelivr.net/gh/microsoft/winget-pkgs@master",
                "https://raw.githubusercontent.com/microsoft/winget-pkgs/master",
            ):
                raw_url = f"{base}/{rel}/{ver_q}/{suf_q}"
                try:
                    req = urllib.request.Request(raw_url, headers={"User-Agent": USER_AGENT})
                    with urllib.request.urlopen(req, timeout=12) as resp:
                        yml = resp.read().decode("utf-8", errors="replace")
                    if "InstallerUrl:" in yml:
                        break
                except Exception:
                    continue
            if "InstallerUrl:" in yml:
                break
    if not yml or "InstallerUrl:" not in yml:
        return None
    raw_urls = [u.strip("'\"") for u in re.findall(r"InstallerUrl:\s*(\S+)", yml)]
    # Exclude ARM64/ARM32 installers on x86_64 hosts; prefer portable/zip or x64/amd64 builds first!
    x86_urls = [u for u in raw_urls if not any(a in u.lower() for a in ("arm64", "aarch64", "arm32", "win-arm"))]
    if not x86_urls:
        return None
    chosen = (
        next((u for u in x86_urls if u.lower().endswith((".zip", ".7z")) and ("64" in u or "amd64" in u.lower())), None)
        or next((u for u in x86_urls if u.lower().endswith((".zip", ".7z"))), None)
        or next((u for u in x86_urls if "64" in u or "amd64" in u.lower()), None)
        or x86_urls[0]
    )
    itype_m = re.search(r"InstallerType:\s*(\S+)", yml)
    itype = itype_m.group(1).lower() if itype_m else "exe"
    if chosen.lower().endswith((".zip", ".7z")):
        itype = "zip"
    silent_m = re.search(r"Silent:\s*([^\n]+)", yml)
    silent_args = shlex.split(silent_m.group(1).strip().strip("'\"")) if silent_m else []
    return {
        "version": ver or "latest",
        "installer_url": chosen,
        "installer_type": itype,
        "silent_args": silent_args,
    }


def discover_winget_candidates(already: set[str], limit: int, offset: int = 0) -> list[dict[str, Any]]:
    if not WINGET_DB.is_file():
        return []
    conn = sqlite3.connect(str(WINGET_DB))
    rows = conn.execute("SELECT id, name, latest_version FROM packages ORDER BY id").fetchall()
    conn.close()
    out: list[dict[str, Any]] = []
    skipped = 0
    for pkg_id, name, latest_ver in rows:
        rid = f"winget:{pkg_id}"
        if rid in already or any(s in pkg_id.lower() for s in SKIP_WIN_SUBSTRS):
            continue
        if skipped < offset:
            skipped += 1
            continue
        out.append(
            {
                "id": rid,
                "name": name or pkg_id,
                "version": latest_ver or "latest",
                "platform": "Windows",
                "source": "winget",
                "category": "System & Utilities",
                "kind": "gui",
                "install": {"method": "winget", "pkg_id": pkg_id, "latest_version": latest_ver or ""},
                "launch": {},
                "toolkits": ["Win32"],
            }
        )
        if len(out) >= limit:
            break
    return out


def discover_arch_candidates(already: set[str], limit: int, offset: int = 0) -> list[dict[str, Any]]:
    # Prefer official pacman -F files DB when synced: lists ONLY packages with real GUI .desktop or usr/bin/ executables!
    gui_set: set[str] = set()
    ordered_pkgs: list[str] = []
    used_files_db = False
    try:
        gui_lines = subprocess.check_output(
            ["pacman", "-Fqx", r"^usr/share/applications/.*\.desktop$"],
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=60,
        ).splitlines()
        gui_set = {ln.strip().split("/", 1)[-1] for ln in gui_lines if ln.strip()}
        bin_lines = subprocess.check_output(
            ["pacman", "-Fqx", r"^usr/bin/."],
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=60,
        ).splitlines()
        bin_set = {ln.strip().split("/", 1)[-1] for ln in bin_lines if ln.strip()}
        # GUI desktop apps first (sorted), then all remaining real binary packages (sorted)!
        ordered_pkgs = sorted(gui_set) + sorted(bin_set - gui_set)
        used_files_db = True
    except Exception:
        ordered_pkgs = subprocess.check_output(["pacman", "-Slq", "core", "extra"], text=True).splitlines()

    skip_prefixes = SKIP_ARCH_BIN_PREFIXES if used_files_db else SKIP_ARCH_PREFIXES
    out: list[dict[str, Any]] = []
    skipped = 0
    for pkg in ordered_pkgs:
        low = pkg.lower()
        if any(low.startswith(p) for p in skip_prefixes) or any(low.endswith(s) for s in SKIP_ARCH_SUFFIXES):
            continue
        rid = f"arch-native:{pkg}"
        if rid in already:
            continue
        if skipped < offset:
            skipped += 1
            continue
        is_gui = pkg in gui_set
        out.append(
            {
                "id": rid,
                "name": pkg,
                "version": "latest",
                "platform": "Native Linux",
                "source": "arch-native",
                "category": "Desktop Applications" if is_gui else "System & Utilities",
                "kind": "gui" if is_gui else "cli",
                "install": {"method": "arch-native", "pkg_id": pkg},
                "launch": {},
                "toolkits": ["Native Wayland"] if is_gui else ["Native Linux ELF"],
            }
        )
        if len(out) >= limit:
            break
    return out


_GH_TOKEN_CACHE: str | None = None


def _cached_gh_token() -> str:
    global _GH_TOKEN_CACHE
    if _GH_TOKEN_CACHE is None:
        try:
            r = subprocess.run(
                ["gh", "auth", "token"],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                timeout=5,
                check=False,
            )
            _GH_TOKEN_CACHE = r.stdout.strip() if r.returncode == 0 else ""
        except Exception:
            _GH_TOKEN_CACHE = ""
    return _GH_TOKEN_CACHE


def discover_choco_candidates(already: set[str], limit: int, offset: int = 0) -> list[dict[str, Any]]:
    """Query Chocolatey Community OData v2 API for official Windows apps (no auth rate limit)."""
    out: list[dict[str, Any]] = []
    skip = offset
    page_size = 100
    ns = {
        "a": "http://www.w3.org/2005/Atom",
        "m": "http://schemas.microsoft.com/ado/2007/08/dataservices/metadata",
        "d": "http://schemas.microsoft.com/ado/2007/08/dataservices",
    }
    seen_bases: set[str] = set()
    while len(out) < limit and skip < offset + max(limit * 4, 2000):
        url = (
            "https://community.chocolatey.org/api/v2/Packages()"
            f"?$filter=IsLatestVersion%20eq%20true&$orderby=DownloadCount%20desc&$top={page_size}&$skip={skip}"
        )
        try:
            req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
            with urllib.request.urlopen(req, timeout=20) as resp:
                xml_bytes = resp.read()
        except Exception:
            break
        try:
            root = ET.fromstring(xml_bytes)
        except Exception:
            break
        entries = root.findall("a:entry", ns)
        if not entries:
            break
        for ent in entries:
            props = ent.find("m:properties", ns)
            content = ent.find("a:content", ns)
            if props is None or content is None:
                continue
            pkg_id = (props.findtext("d:Id", "", ns) or ent.findtext("a:title", "", ns) or "").strip()
            ver = (props.findtext("d:Version", "", ns) or "latest").strip()
            title = (props.findtext("d:Title", "", ns) or pkg_id).strip()
            nupkg_url = content.attrib.get("src", "").strip()
            if not pkg_id or not nupkg_url:
                continue
            low = pkg_id.lower()
            if any(s in low for s in SKIP_WIN_SUBSTRS):
                continue
            rid = f"choco:{pkg_id}"
            base = re.sub(r"\.(?:install|portable|commandline)$", "", low)
            if rid in already or f"choco:{base}" in already or base in seen_bases:
                continue
            seen_bases.add(base)
            out.append(
                {
                    "id": rid,
                    "name": title or pkg_id,
                    "version": ver,
                    "platform": "Windows",
                    "source": "choco",
                    "category": "System & Utilities",
                    "kind": "gui",
                    "install": {"method": "choco", "pkg_id": pkg_id, "nupkg_url": nupkg_url},
                    "launch": {},
                    "toolkits": ["Win32"],
                }
            )
            if len(out) >= limit:
                break
        skip += page_size
    return out


def run_choco_recipe(
    recipe: dict[str, Any], comp: HeadlessComp, pfx_tpl: PrefixTemplate, job_dir: Path, max_mb: int
) -> tuple[bool, str, dict[str, Any]]:
    """Inspect official Chocolatey .nupkg: run embedded EXE directly or resolve upstream URL from chocolateyInstall.ps1."""
    inst = recipe["install"]
    if inst.get("installer_url"):
        return run_windows_portable_or_installer(recipe, comp, pfx_tpl, job_dir, max_mb=max_mb)
    nupkg_url = inst.get("nupkg_url", "")
    if not nupkg_url:
        return False, "choco_no_nupkg_url", recipe
    nupkg = job_dir / "pkg.nupkg"
    ok, err = download_file(nupkg_url, nupkg, max_mb=max_mb, timeout=30)
    if not ok:
        return False, err, recipe
    ext_dir = job_dir / "nupkg_ext"
    if not _extract_archive(nupkg, ext_dir):
        return False, "choco_nupkg_extract_failed", recipe
    nupkg.unlink(missing_ok=True)
    # 1. Check for directly bundled executables or archives inside the .nupkg (portable Chocolatey packages!)
    embedded_exes = [
        p
        for p in ext_dir.rglob("*")
        if p.is_file()
        and (
            (p.suffix.lower() == ".exe" and not any(b in p.name.lower() for b in ("unins", "setup", "install", "7z")))
            or p.suffix.lower() in (".zip", ".7z")
        )
    ]
    if embedded_exes:
        recipe["install"]["installer_url"] = nupkg_url
        recipe["install"]["installer_type"] = "zip"
        return run_windows_portable_or_installer(recipe, comp, pfx_tpl, job_dir, max_mb=max_mb)
    # 2. Parse tools/*.ps1 for official upstream url64bit / $url64 / url
    for ps1 in ext_dir.rglob("*.ps1"):
        txt = ps1.read_text(errors="replace")
        urls = re.findall(r"""(?i)\$?(?:url64bit|url64|url)\s*=\s*['"](https?://[^'"]+)['"]""", txt)
        if not urls:
            urls = re.findall(r"""(?i)(https?://[^\s'"`)]+\.(?:exe|msi|zip|7z|tar\.gz|tar\.xz))""", txt)
        if urls:
            chosen = next((u for u in urls if "64" in u or "amd64" in u.lower()), urls[0])
            recipe["install"]["installer_url"] = chosen
            recipe["install"]["installer_type"] = (
                "portable_archive" if chosen.lower().endswith((".zip", ".7z", ".tar.gz", ".tar.xz")) else "exe"
            )
            return run_windows_portable_or_installer(recipe, comp, pfx_tpl, job_dir, max_mb=max_mb)
    return False, "choco_no_upstream_url", recipe


def discover_appimage_candidates(already: set[str], limit: int, offset: int = 0) -> list[dict[str, Any]]:
    """Discover official Linux GUI AppImages from AppImageHub (https://appimage.github.io/feed.json)."""
    try:
        req = urllib.request.Request("https://appimage.github.io/feed.json", headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=20) as resp:
            feed = json.loads(resp.read().decode("utf-8", errors="replace"))
    except Exception:
        return []
    out: list[dict[str, Any]] = []
    skipped = 0
    for item in feed.get("items", []):
        name = (item.get("name") or "").strip()
        if not name:
            continue
        slug = re.sub(r"[^a-zA-Z0-9._-]+", "-", name).strip("-").lower()
        rid = f"appimage:{slug}"
        if rid in already:
            continue
        gh_repo = ""
        for lnk in item.get("links") or []:
            if isinstance(lnk, dict) and lnk.get("type") == "GitHub" and lnk.get("url"):
                gh_repo = lnk["url"].strip().rstrip("/")
                break
        if not gh_repo:
            continue
        if skipped < offset:
            skipped += 1
            continue
        cats = item.get("categories") or []
        cat = str(cats[0]) if cats else "Desktop Applications"
        out.append(
            {
                "id": rid,
                "name": name,
                "version": "latest",
                "platform": "Native Linux",
                "source": "appimage",
                "category": cat,
                "kind": "gui",
                "install": {"method": "appimage", "pkg_id": slug, "github_repo": gh_repo},
                "launch": {"probe_type": "gui"},
                "toolkits": ["AppImage Wayland"],
            }
        )
        if len(out) >= limit:
            break
    return out


def run_appimage_recipe(
    recipe: dict[str, Any], comp: HeadlessComp, job_dir: Path, max_mb: int
) -> tuple[bool, str, dict[str, Any]]:
    """Download official x86_64 AppImage from GitHub releases, run on headless GPU Wayland, verify pixels, purge."""
    inst = recipe["install"]
    url = inst.get("installer_url", "")
    if not url:
        repo = inst.get("github_repo", "")
        if not repo:
            return False, "appimage_no_repo", recipe
        headers = {"User-Agent": USER_AGENT, "Accept": "application/vnd.github+json"}
        tok = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or _cached_gh_token()
        if tok:
            headers["Authorization"] = f"Bearer {tok}"
        try:
            api = f"https://api.github.com/repos/{repo}/releases/latest"
            with urllib.request.urlopen(urllib.request.Request(api, headers=headers), timeout=12) as resp:
                rel = json.loads(resp.read().decode("utf-8", errors="replace"))
            recipe["version"] = str(rel.get("tag_name") or "latest").lstrip("v")
            assets = rel.get("assets") or []
            cand = [
                a["browser_download_url"]
                for a in assets
                if a.get("name", "").lower().endswith(".appimage")
                and not any(b in a["name"].lower() for b in ("arm64", "aarch64", "armhf", "i386", "i686"))
            ]
            if not cand:
                return False, "appimage_no_x64_asset", recipe
            url = cand[0]
            inst["installer_url"] = url
        except Exception:
            return False, "appimage_release_unavailable", recipe
    ai_path = job_dir / "app.AppImage"
    ok, err = download_file(url, ai_path, max_mb=max_mb, timeout=45)
    if not ok:
        return False, err, recipe
    os.chmod(ai_path, 0o755)
    jtmp = job_dir / "tmp"
    jtmp.mkdir(parents=True, exist_ok=True)
    env = comp.env(allow_x11=True)
    env["TMPDIR"] = env["TEMP"] = env["TMP"] = str(jtmp)
    # Extract explicitly inside job_dir (NEVER use APPIMAGE_EXTRACT_AND_RUN which leaks /tmp/appimage_extracted_*)!
    ext_r = subprocess.run(
        [str(ai_path), "--appimage-extract"],
        cwd=str(job_dir),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        timeout=30,
        check=False,
    )
    ai_path.unlink(missing_ok=True)
    apprun = job_dir / "squashfs-root" / "AppRun"
    if ext_r.returncode != 0 or not apprun.is_file():
        return False, "appimage_extract_failed", recipe
    os.chmod(apprun, 0o755)
    shot = job_dir / "shot.png"
    ok, code, proof = verify_gui_process(
        comp, [str(apprun), "--no-sandbox"], env, apprun.parent, shot, timeout_secs=12.0
    )
    if ok:
        recipe["kind"] = "gui"
        recipe["toolkits"] = ["AppImage Wayland"]
        recipe["launch"] = {"probe_type": "gui", "args": ["--no-sandbox"]}
        return True, proof, recipe
    return False, code, recipe


def discover_flathub_candidates(already: set[str], limit: int, offset: int = 0) -> list[dict[str, Any]]:
    try:
        lines = subprocess.check_output(
            ["flatpak", "remote-ls", "--user", "--app", "--columns=application,name,version", "flathub"],
            text=True,
            stderr=subprocess.DEVNULL,
        ).splitlines()
    except Exception:
        return []
    out: list[dict[str, Any]] = []
    skipped = 0
    for ln in lines:
        parts = ln.split("\t")
        if not parts:
            continue
        app_id = parts[0].strip()
        name = parts[1].strip() if len(parts) > 1 and parts[1].strip() else app_id
        ver = parts[2].strip() if len(parts) > 2 and parts[2].strip() else "latest"
        rid = f"flathub:{app_id}"
        if rid in already:
            continue
        if skipped < offset:
            skipped += 1
            continue
        out.append(
            {
                "id": rid,
                "name": name,
                "version": ver,
                "platform": "Native Linux",
                "source": "flathub",
                "category": "Desktop Applications",
                "kind": "gui",
                "install": {"method": "flathub", "pkg_id": app_id},
                "launch": {"probe_type": "gui"},
                "toolkits": ["Flatpak Wayland"],
            }
        )
        if len(out) >= limit:
            break
    return out


# ---------------------------------------------------------------------------
# Recipe & results persistence + backfill + catalog merge
# ---------------------------------------------------------------------------


def append_jsonl(path: Path, record: dict[str, Any]) -> None:
    line = json.dumps(record, ensure_ascii=False, separators=(",", ":")) + "\n"
    with FILE_LOCK:
        path.parent.mkdir(parents=True, exist_ok=True)
        with open(path, "a", encoding="utf-8") as fh:
            fcntl.flock(fh.fileno(), fcntl.LOCK_EX)
            fh.write(line)
            fh.flush()
            os.fsync(fh.fileno())
            fcntl.flock(fh.fileno(), fcntl.LOCK_UN)


def _needs_no_new_run(record: dict[str, Any]) -> bool:
    """Return whether a stored result still stands: a failure does, and so does a pass with a proof."""
    kind = {"kind": record.get("kind", "gui"), "platform": record.get("platform", "Windows")}
    return "passed" not in record or not record["passed"] or claims.is_proof(kind, str(record.get("proof") or ""))


def load_jsonl_ids(path: Path) -> set[str]:
    """Return the identifiers in a file with recipes or results, without passes that have no proof."""
    ids: set[str] = set()
    if not path.is_file():
        return ids
    with open(path, encoding="utf-8") as fh:
        for ln in fh:
            ln = ln.strip()
            if not ln:
                continue
            try:
                record = json.loads(ln)
                if _needs_no_new_run(record):
                    ids.add(record["id"])
            except Exception:
                pass
    return ids


def backfill_recipes() -> int:
    """Populate `reports/compat-recipes.jsonl` for all existing entries in `fleet-catalog.json`."""
    existing_recipes = load_jsonl_ids(RECIPES_PATH)
    fc = json.loads(FLEET_CATALOG.read_text(encoding="utf-8"))
    added = 0
    for e in fc.get("entries", []):
        rid = e["id"]
        if rid in existing_recipes:
            continue
        src = e.get("source", rid.split(":", 1)[0])
        pkg_id = rid.split(":", 1)[1] if ":" in rid else rid
        method = "scoop" if src.startswith("scoop-") else src
        recipe = {
            "id": rid,
            "name": e.get("name", pkg_id),
            "version": e.get("version", "latest"),
            "platform": e.get("platform", "Windows"),
            "source": src,
            "category": e.get("category", "System & Utilities"),
            "kind": e.get("kind", "gui"),
            "install": {"method": method, "pkg_id": pkg_id},
            "launch": {"probe_type": e.get("kind", "gui")},
            "toolkits": e.get("toolkits", ["Win32"]),
        }
        append_jsonl(RECIPES_PATH, recipe)
        existing_recipes.add(rid)
        added += 1
    print(f"Backfilled {added} existing recipes -> total recipes: {len(existing_recipes)}")
    return len(existing_recipes)


def merge_results() -> dict[str, Any]:
    """Atomically merge `reports/fleet-results-*.jsonl` into `docs/compat-index/fleet-catalog.json`."""
    fc = json.loads(FLEET_CATALOG.read_text(encoding="utf-8"))
    by_id: dict[str, dict[str, Any]] = {e["id"]: e for e in fc.get("entries", [])}
    today = dt.date.today().isoformat()

    for rf in sorted((REPO_ROOT / "reports").glob("fleet-results-*.jsonl")):
        with open(rf, encoding="utf-8") as fh:
            for ln in fh:
                ln = ln.strip()
                if not ln:
                    continue
                try:
                    rec = json.loads(ln)
                except Exception:
                    continue
                kind = {"kind": rec.get("kind", "gui"), "platform": rec.get("platform", "Windows")}
                if not rec.get("passed") or not claims.is_proof(kind, rec["proof"]):
                    continue
                rid = rec["id"]
                dev = rec["device"]
                entry = by_id.get(rid)
                if entry is None:
                    entry = {
                        "id": rid,
                        "name": rec["name"],
                        "version": rec.get("version", "latest"),
                        "category": rec.get("category", "System & Utilities"),
                        "platform": rec.get("platform", "Windows"),
                        "source": rec.get("source", rid.split(":", 1)[0]),
                        "kind": rec.get("kind", "gui"),
                        "status": "launch_verified",
                        "toolkits": rec.get("toolkits", ["Win32"]),
                        "verified": rec.get("verified", today),
                        "devices": {},
                    }
                    by_id[rid] = entry
                proof_clean = re.sub(r"[0-9a-fA-F]{32,}", lambda m: m.group(0)[:10], rec["proof"])
                entry["devices"][dev] = {"status": "certified", "proof": proof_clean}
                if rec.get("verified", "") > entry.get("verified", ""):
                    entry["verified"] = rec["verified"]
                if rec.get("kind") == "gui":
                    entry["kind"] = "gui"

    entries = sorted(claims.only_with_proof(list(by_id.values())), key=lambda x: (x["name"].lower(), x["id"]))
    text = claims.catalog_text(dt.datetime.now(dt.UTC).strftime("%Y-%m-%dT%H:%M:%SZ"), entries)
    summary: dict[str, Any] = json.loads(text)["summary"]
    tmp = FLEET_CATALOG.with_suffix(".json.tmp")
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, FLEET_CATALOG)
    print(json.dumps(summary, indent=2))
    return summary


# ---------------------------------------------------------------------------
# Main worker loop
# ---------------------------------------------------------------------------


def execute_recipe(
    recipe: dict[str, Any],
    comp: HeadlessComp,
    pfx_tpl: PrefixTemplate,
    worker_dir: Path,
    max_mb: int,
    work_root: Path,
) -> tuple[bool, str, dict[str, Any]]:
    method = recipe["install"]["method"]
    job_hash = hashlib.sha1(recipe["id"].encode()).hexdigest()[:10]
    job_dir = worker_dir / f"job_{job_hash}_{int(time.time())}"
    job_dir.mkdir(parents=True, exist_ok=True)
    try:
        if method == "arch-native":
            return run_arch_native_recipe(recipe, comp, job_dir, max_mb=max_mb)
        if method == "flathub":
            return run_flathub_recipe(recipe, comp, job_dir)
        if method == "appimage":
            return run_appimage_recipe(recipe, comp, job_dir, max_mb=max_mb)
        if method == "winget":
            if not recipe["install"].get("installer_url"):
                info = _winget_manifest_info(
                    recipe["install"]["pkg_id"],
                    recipe["install"].get("latest_version", "") or recipe.get("version", ""),
                )
                if not info:
                    return False, "winget_manifest_unavailable", recipe
                recipe["version"] = info["version"]
                recipe["install"].update(info)
            return run_windows_portable_or_installer(recipe, comp, pfx_tpl, job_dir, max_mb=max_mb)
        if method == "choco":
            return run_choco_recipe(recipe, comp, pfx_tpl, job_dir, max_mb=max_mb)
        if method == "scoop":
            if not recipe["install"].get("installer_url"):
                # Backfilled scoop recipe: look up manifest in cloned bucket
                src = recipe["source"]
                mf = work_root / "scoop-buckets" / src / "bucket" / f"{recipe['install']['pkg_id']}.json"
                if mf.is_file():
                    m = json.loads(mf.read_text(errors="replace"))
                    arch = m.get("architecture", {})
                    u = (arch.get("64bit") or arch.get("32bit") or m).get("url")
                    if isinstance(u, list):
                        u = u[0] if u else ""
                    if isinstance(u, str) and u.startswith(("http://", "https://")):
                        recipe["install"]["installer_url"] = u.split("#", 1)[0]
                        recipe["install"]["installer_type"] = (
                            "portable_archive"
                            if recipe["install"]["installer_url"]
                            .lower()
                            .endswith((".zip", ".7z", ".tar.gz", ".tar.xz", ".rar"))
                            else "portable_exe"
                        )
            return run_windows_portable_or_installer(recipe, comp, pfx_tpl, job_dir, max_mb=max_mb)
        return False, f"unsupported_method:{method}", recipe
    finally:
        safe_rmtree(job_dir)


def run_batch(args: argparse.Namespace) -> None:
    work_root = Path(args.work_root)
    work_root.mkdir(parents=True, exist_ok=True)
    results_path = REPO_ROOT / "reports" / f"fleet-results-{args.device}.jsonl"
    guard = ResourceGuard(
        work_root=work_root,
        min_free_gb=args.min_free_gb,
        min_tmp_gb=args.min_tmp_gb,
        min_avail_ram_mb=args.min_ram_mb,
        max_load=args.max_load,
    )
    pfx_tpl = PrefixTemplate(work_root)

    retry_prefixes = tuple(c.strip() for c in args.retry_codes.split(",") if c.strip())
    if retry_prefixes and results_path.is_file():
        already_device = set()
        with open(results_path, encoding="utf-8") as fh:
            for ln in fh:
                ln = ln.strip()
                if not ln:
                    continue
                try:
                    rec = json.loads(ln)
                    if rec.get("passed"):
                        if _needs_no_new_run(rec):
                            already_device.add(rec["id"])
                    else:
                        pf = str(rec.get("proof") or "")
                        if not any(pf.startswith(p) for p in retry_prefixes):
                            already_device.add(rec["id"])
                except Exception:
                    pass
    else:
        already_device = load_jsonl_ids(results_path)
    already_catalog = {e["id"] for e in json.loads(FLEET_CATALOG.read_text()).get("entries", [])}
    saved_recipes = load_jsonl_ids(RECIPES_PATH)

    queue: list[dict[str, Any]] = []
    if args.replay:
        rpath = Path(args.replay)
        with open(rpath, encoding="utf-8") as fh:
            for ln in fh:
                ln = ln.strip()
                if not ln:
                    continue
                rec = json.loads(ln)
                if rec["id"] not in already_device:
                    queue.append(rec)
        if args.limit > 0:
            queue = queue[: args.limit]
    else:
        already = already_catalog | already_device
        sources = [s.strip() for s in args.sources.split(",") if s.strip()]
        per_src = max(1, args.limit)
        for src in sources:
            if src == "arch-native":
                queue.extend(discover_arch_candidates(already, per_src, offset=args.offset))
            elif src == "scoop":
                queue.extend(discover_scoop_candidates(work_root, already, per_src, offset=args.offset))
            elif src == "choco":
                queue.extend(discover_choco_candidates(already, per_src, offset=args.offset))
            elif src == "winget":
                queue.extend(discover_winget_candidates(already, per_src, offset=args.offset))
            elif src == "flathub":
                queue.extend(discover_flathub_candidates(already, per_src, offset=args.offset))
            elif src == "appimage":
                queue.extend(discover_appimage_candidates(already, per_src, offset=args.offset))
        queue = queue[: args.limit]

    print(
        f"[FLEET] device={args.device} workers={args.workers} queued={len(queue)} "
        f"min_free_gb={args.min_free_gb} min_ram_mb={args.min_ram_mb} max_load={args.max_load}",
        flush=True,
    )
    if not queue:
        return

    counters = {"done": 0, "pass": 0, "fail": 0, "gui": 0, "cli": 0}
    cnt_lock = threading.Lock()
    idx_iter = iter(queue)
    iter_lock = threading.Lock()
    t0 = time.monotonic()

    def worker(wid: int) -> None:
        wdir = work_root / f"w{wid}"
        wdir.mkdir(parents=True, exist_ok=True)
        comp = HeadlessComp(wdir, wid)
        flatpak_runs = 0
        try:
            comp.ensure_running()
            while not STOP_EVENT.is_set():
                if not guard.wait_until_safe():
                    break
                with iter_lock:
                    recipe = next(idx_iter, None)
                if recipe is None:
                    break
                try:
                    passed, detail, updated_recipe = execute_recipe(
                        recipe, comp, pfx_tpl, wdir, max_mb=args.max_download_mb, work_root=work_root
                    )
                except Exception as exc:
                    passed, detail, updated_recipe = False, f"worker_exc:{type(exc).__name__}", recipe
                if recipe["install"]["method"] == "flathub":
                    flatpak_runs += 1
                    if flatpak_runs % 12 == 0:
                        try:
                            subprocess.run(
                                ["flatpak", "uninstall", "--user", "--unused", "-y", "--noninteractive"],
                                stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL,
                                timeout=180,
                                check=False,
                            )
                        except Exception:
                            pass
                today = dt.date.today().isoformat()
                res_row = {
                    "id": updated_recipe["id"],
                    "name": updated_recipe["name"],
                    "version": updated_recipe.get("version", "latest"),
                    "platform": updated_recipe.get("platform", "Windows"),
                    "source": updated_recipe.get("source", ""),
                    "category": updated_recipe.get("category", "System & Utilities"),
                    "kind": updated_recipe.get("kind", "cli"),
                    "toolkits": updated_recipe.get("toolkits", []),
                    "device": args.device,
                    "passed": passed,
                    "proof": detail,
                    "verified": today,
                }
                append_jsonl(results_path, res_row)
                if passed and updated_recipe["id"] not in saved_recipes:
                    append_jsonl(RECIPES_PATH, updated_recipe)
                    with FILE_LOCK:
                        saved_recipes.add(updated_recipe["id"])
                with cnt_lock:
                    counters["done"] += 1
                    if passed:
                        counters["pass"] += 1
                        counters[updated_recipe.get("kind", "cli")] += 1
                    else:
                        counters["fail"] += 1
                    if counters["done"] % 25 == 0 or counters["done"] == len(queue):
                        elapsed = max(1.0, time.monotonic() - t0)
                        rate = counters["done"] / (elapsed / 60.0)
                        free_gb = shutil.disk_usage("/").free / 1024**3
                        ram_mb = ResourceGuard.mem_avail_mb()
                        print(
                            f"[PROGRESS] {counters['done']}/{len(queue)} | pass={counters['pass']} "
                            f"(gui={counters['gui']} cli={counters['cli']}) fail={counters['fail']} | "
                            f"{rate:.1f} apps/min | / free={free_gb:.1f}G | RAM avail={ram_mb}M",
                            flush=True,
                        )
        finally:
            comp.stop()
            safe_rmtree(wdir)

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        futs = [pool.submit(worker, i) for i in range(args.workers)]
        for f in futs:
            f.result()

    # Final cleanup of base prefix if requested
    if args.clean_after:
        safe_rmtree(work_root)
    print(f"[DONE] {counters}", flush=True)


def main() -> None:
    ap = argparse.ArgumentParser(description="NeoDesk OS 20k bare-metal app certification & recipe replay harness")
    ap.add_argument("--device", default="irisxe", help="Device key (irisxe, uhd617, gtx1080ti, gtx1650)")
    ap.add_argument("--sources", default="arch-native,scoop,winget,flathub", help="Comma-separated discovery sources")
    ap.add_argument("--replay", default="", help="Path to saved compat-recipes.jsonl to replay on this machine")
    ap.add_argument("--limit", type=int, default=500, help="Max candidates to process in this batch")
    ap.add_argument("--offset", type=int, default=0, help="Candidate offset for sharding across machines")
    ap.add_argument("--workers", type=int, default=2, help="Parallel isolated worker count")
    ap.add_argument(
        "--work-root", default="/var/tmp/fleet-work", help="Disposable scratch directory (on NVMe, not /tmp)"
    )
    ap.add_argument("--min-free-gb", type=float, default=14.0, help="Hard free disk floor on / in GiB")
    ap.add_argument("--min-tmp-gb", type=float, default=1.5, help="Hard free disk floor on /tmp in GiB")
    ap.add_argument("--min-ram-mb", type=int, default=2048, help="Min available RAM in MiB before starting a job")
    ap.add_argument("--max-load", type=float, default=6.0, help="Max 1-min loadavg before throttling")
    ap.add_argument("--max-download-mb", type=int, default=100, help="Max single installer/package size in MiB")
    ap.add_argument(
        "--retry-codes",
        default="",
        help="Comma-separated failure proof prefixes to retry (e.g. too_large,install_timeout)",
    )
    ap.add_argument(
        "--backfill-recipes", action="store_true", help="Backfill recipes for existing fleet-catalog.json entries"
    )
    ap.add_argument("--merge", action="store_true", help="Merge all fleet-results-*.jsonl into fleet-catalog.json")
    ap.add_argument("--clean-after", action="store_true", help="Wipe work-root completely after batch completes")
    args = ap.parse_args()

    if args.backfill_recipes:
        backfill_recipes()
    if args.merge:
        merge_results()
    if not args.backfill_recipes and not args.merge:
        run_batch(args)


if __name__ == "__main__":
    main()
