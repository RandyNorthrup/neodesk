#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Tests the Windows shims in a new Wine prefix. Needs mingw-w64-gcc.
#
# Usage: run.sh [shims_dir] [wine]
set -euo pipefail

SHIMS="${1:-/usr/share/neodesk/compat/shims}"
WINE="${2:-wine}"
SOURCES="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WINESERVER="$(dirname "$(command -v "$WINE")")/wineserver"
WORK="$(mktemp -d)"
export WINEPREFIX="$WORK/prefix" WINEDEBUG=-all

cleanup() {
	"$WINESERVER" -k || true
	rm -rf "$WORK"
}
trap cleanup EXIT

x86_64-w64-mingw32-gcc -Wall -Wextra -Werror "$SOURCES/window-threads.c" -o "$WORK/window-threads.exe"
timeout 60 "$WINE" wineboot --init
cp --remove-destination "$SHIMS"/{ole32,ole32_wine,neodesk_compat_shim}.dll "$WINEPREFIX/drive_c/windows/system32/"
# A running session keeps the old file
"$WINESERVER" -k -w

expected=$'shim loaded: 1\nthreads that crashed: 0'
for _ in 1 2 3; do
	printed="$(WINEDLLOVERRIDES=ole32=n,b timeout 20 "$WINE" "$WORK/window-threads.exe" 2>/dev/null | tr -d '\r' || true)"
	if [ "$printed" != "$expected" ]; then
		printf 'WRONG window-threads\n%s\n' "$printed"
		exit 1
	fi
done
echo "ok    window-threads"
