#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# NeoDesk rapid live-reload helper for development & prototyping without logging out.
#
# Usage:
#   scripts/dev-live-reload.sh [all|shell|bar|compat|explorer|setup|assets|comp-preview|reset] [--debug] [--no-build]
#
# What switches LIVE with ZERO logout (all open windows stay untouched):
#   - neodesk-shell  (Dock, Launcher, Settings, Live Wallpapers, Per-Monitor Screensaver, OSD, Notifications)
#   - neodesk-bar    (Top Bar, All-Workspaces Bar, Crisp HiDPI Thumbnails, Top Bar Slide-Out Menus, Flyouts)
#   - neodesk-compat (1-Click Windows/ROM Runner, Top Bar Menu Bridge, Games & Firmware Hub)
#   - neodesk-explorer, neodesk-indexer, neodesk CLI, neodesk-lock, neodesk-greeter
#   - Live compositor config & shortcuts reload (gaps, cursor theme/size, Game Mode, shortcuts.toml)
#   - User ROM MIME icons & desktop database (~/.local/share/icons + ~/.local/share/mime)
#
# For live prototyping of neodesk-comp binary changes without touching your main DRM session:
#   scripts/dev-live-reload.sh comp-preview
# launches an isolated nested neodesk-comp window right inside your active desktop.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="all"
PROFILE="release"
CARGO_FLAG="--release"
NO_BUILD=0
for arg in "$@"; do
  case "$arg" in
    --debug) PROFILE="debug"; CARGO_FLAG="" ;;
    --no-build) NO_BUILD=1 ;;
    all|shell|bar|compat|explorer|setup|assets|comp-preview|reset) TARGET="$arg" ;;
    *)
      echo "Unknown argument: $arg (expected: all|shell|bar|compat|explorer|setup|assets|comp-preview|reset [--debug] [--no-build])" >&2
      exit 2
      ;;
  esac
done

BIN_DIR="$ROOT/target/$PROFILE"
LOCAL_BIN="${HOME}/.local/bin"
SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
mkdir -p "$LOCAL_BIN"

install_bin() {
  local name="$1"
  local src="$BIN_DIR/$name"
  [[ -f "$src" ]] || return 0
  # Atomic install into ~/.local/bin (always user-writable, zero ETXTBSY) and /usr/bin when writable.
  install -m 0755 "$src" "$LOCAL_BIN/$name"
  if [[ -w /usr/bin ]]; then
    install -m 0755 "$src" "/usr/bin/$name"
  fi
}

sync_user_assets() {
  local icon_dest="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/mimetypes"
  local mime_dest="${XDG_DATA_HOME:-$HOME/.local/share}/mime/packages"
  local app_dest="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  local thumb_dest="${XDG_DATA_HOME:-$HOME/.local/share}/thumbnailers"
  local wp_dest="${XDG_DATA_HOME:-$HOME/.local/share}/neodesk/wallpapers"
  mkdir -p "$icon_dest" "$mime_dest" "$app_dest" "$thumb_dest" "$wp_dest"
  cp -f "$ROOT"/data/icons/hicolor/scalable/mimetypes/neodesk-rom-*.svg "$icon_dest/" 2>/dev/null || true
  cp -f "$ROOT/data/mime/neodesk-roms.xml" "$mime_dest/" 2>/dev/null || true
  cp -f "$ROOT/data/applications/org.neodesk.Compat.desktop" "$app_dest/" 2>/dev/null || true
  cp -f "$ROOT/data/compat/neodesk-exe.thumbnailer" "$thumb_dest/" 2>/dev/null || true
  cp -f "$ROOT"/data/wallpapers/neodesk-*.png "$wp_dest/" 2>/dev/null || true
  command -v update-mime-database >/dev/null 2>&1 && update-mime-database "${XDG_DATA_HOME:-$HOME/.local/share}/mime" >/dev/null 2>&1 || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor" >/dev/null 2>&1 || true
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$app_dest" >/dev/null 2>&1 || true
}

reload_comp_live() {
  python3 - <<'PY' 2>/dev/null || true
import os, socket
from pathlib import Path
run = Path(os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}"))
for sock in [run / "neodesk-comp.sock", run / "neodesk" / "comp.sock"]:
    if sock.exists():
        for payload in (b'{"cmd":"reload_config"}\n', b'{"cmd":"reload_shortcuts"}\n'):
            try:
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
                    s.settimeout(1.5)
                    s.connect(str(sock))
                    s.sendall(payload)
                    s.recv(4096)
            except OSError:
                pass
PY
}

unit_for_proc() {
  case "$1" in
    neodesk-shell) echo "neodesk-warm.service" ;;
    neodesk-bar) echo "neodesk-bar.service" ;;
    neodesk-explorer) echo "neodesk-explorer.service" ;;
    neodesk-indexer) echo "neodesk-indexer.service" ;;
    *) echo "" ;;
  esac
}

args_for_proc() {
  case "$1" in
    neodesk-indexer) echo " serve" ;;
    *) echo "" ;;
  esac
}

restart_live_service() {
  local proc="$1"
  local bin="$LOCAL_BIN/$proc"
  [[ -x "$bin" ]] || bin="/usr/bin/$proc"
  [[ -x "$bin" ]] || return 0
  local unit
  unit="$(unit_for_proc "$proc")"
  if [[ -n "$unit" ]] && systemctl --user is-active --quiet "$unit" 2>/dev/null; then
    local dropin_dir="$SYSTEMD_USER_DIR/${unit}.d"
    mkdir -p "$dropin_dir"
    cat >"$dropin_dir/90-dev-override.conf" <<EOF
[Service]
ExecStart=
ExecStart=${bin}$(args_for_proc "$proc")
EOF
    systemctl --user daemon-reload
    systemctl --user restart "$unit"
    echo "Live-reloaded $proc via systemd ($unit -> $bin)"
  else
    pkill -x "$proc" 2>/dev/null || true
    sleep 0.2
    nohup "$bin" >/dev/null 2>&1 </dev/null &
    disown || true
    echo "Live-reloaded $proc ($bin)"
  fi
}

reset_dev_overrides() {
  for unit in neodesk-warm.service neodesk-bar.service neodesk-explorer.service neodesk-indexer.service; do
    rm -f "$SYSTEMD_USER_DIR/${unit}.d/90-dev-override.conf"
  done
  systemctl --user daemon-reload 2>/dev/null || true
  for unit in neodesk-warm.service neodesk-bar.service neodesk-explorer.service; do
    if systemctl --user is-active --quiet "$unit" 2>/dev/null; then
      systemctl --user restart "$unit"
    fi
  done
  echo "Reset systemd user services back to system /usr/bin binaries."
}

maybe_build() {
  if [[ "$NO_BUILD" -eq 0 ]]; then
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG "$@"
  fi
}

case "$TARGET" in
  comp-preview)
    echo "Building neodesk-comp ($PROFILE) for live nested preview..."
    maybe_build -p neodesk-comp
    exec "$BIN_DIR/neodesk-comp" --nested --startup "neodesk-bar & neodesk-shell"
    ;;
  shell)
    maybe_build -p neodesk-shell
    install_bin neodesk-shell
    sync_user_assets
    restart_live_service neodesk-shell
    ;;
  bar)
    maybe_build -p neodesk-bar
    install_bin neodesk-bar
    restart_live_service neodesk-bar
    ;;
  compat)
    maybe_build -p neodesk-compat -p neodesk
    install_bin neodesk-compat
    install_bin neodesk
    sync_user_assets
    ;;
  explorer)
    maybe_build -p neodesk-explorer
    install_bin neodesk-explorer
    sync_user_assets
    restart_live_service neodesk-explorer
    ;;
  setup)
    maybe_build -p neodesk-setup
    install_bin neodesk-setup
    ;;
  assets)
    sync_user_assets
    reload_comp_live
    echo "Synced user icons, MIME types, wallpapers, and reloaded live compositor config/shortcuts."
    ;;
  reset)
    reset_dev_overrides
    ;;
  all)
    maybe_build -p neodesk -p neodesk-bar -p neodesk-shell -p neodesk-compat -p neodesk-explorer -p neodesk-indexer -p neodesk-setup
    for b in neodesk neodesk-bar neodesk-shell neodesk-compat neodesk-explorer neodesk-indexer neodesk-setup; do
      install_bin "$b"
    done
    sync_user_assets
    reload_comp_live
    restart_live_service neodesk-bar
    restart_live_service neodesk-shell
    restart_live_service neodesk-explorer
    ;;
esac
