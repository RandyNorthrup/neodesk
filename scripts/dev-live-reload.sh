#!/usr/bin/env bash
# NeoDesk rapid live-reload helper for development & prototyping without logging out.
#
# Usage:
#   scripts/dev-live-reload.sh [all|shell|bar|compat|explorer|assets|comp-preview] [--debug]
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
TARGET="${1:-all}"
PROFILE="release"
CARGO_FLAG="--release"
if [[ "${2:-}" == "--debug" || "${1:-}" == "--debug" ]]; then
  PROFILE="debug"
  CARGO_FLAG=""
  [[ "$TARGET" == "--debug" ]] && TARGET="all"
fi

BIN_DIR="$ROOT/target/$PROFILE"
LOCAL_BIN="${HOME}/.local/bin"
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

restart_live_service() {
  local proc="$1"
  local bin="$LOCAL_BIN/$proc"
  [[ -x "$bin" ]] || bin="/usr/bin/$proc"
  [[ -x "$bin" ]] || return 0
  pkill -x "$proc" 2>/dev/null || true
  sleep 0.2
  nohup "$bin" >/dev/null 2>&1 </dev/null &
  disown || true
  echo "Live-reloaded $proc ($bin)"
}

case "$TARGET" in
  comp-preview)
    echo "Building neodesk-comp ($PROFILE) for live nested preview..."
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk-comp
    exec "$BIN_DIR/neodesk-comp" --nested --startup "neodesk-bar & neodesk-shell"
    ;;
  shell)
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk-shell
    install_bin neodesk-shell
    sync_user_assets
    restart_live_service neodesk-shell
    ;;
  bar)
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk-bar
    install_bin neodesk-bar
    restart_live_service neodesk-bar
    ;;
  compat)
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk-compat -p neodesk
    install_bin neodesk-compat
    install_bin neodesk
    sync_user_assets
    ;;
  explorer)
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk-explorer
    install_bin neodesk-explorer
    sync_user_assets
    ;;
  setup)
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk-setup
    install_bin neodesk-setup
    ;;
  assets)
    sync_user_assets
    reload_comp_live
    echo "Synced user icons, MIME types, wallpapers, and reloaded live compositor config/shortcuts."
    ;;
  all)
    CARGO_BUILD_JOBS=1 cargo build --locked $CARGO_FLAG -p neodesk -p neodesk-bar -p neodesk-shell -p neodesk-compat -p neodesk-explorer -p neodesk-indexer -p neodesk-setup
    for b in neodesk neodesk-bar neodesk-shell neodesk-compat neodesk-explorer neodesk-indexer neodesk-setup; do
      install_bin "$b"
    done
    sync_user_assets
    reload_comp_live
    restart_live_service neodesk-bar
    restart_live_service neodesk-shell
    ;;
  *)
    echo "Unknown target: $TARGET (expected: all|shell|bar|compat|explorer|assets|comp-preview)" >&2
    exit 2
    ;;
esac
