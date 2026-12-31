#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Tests the Windows shims and AppInit_DLLs loading in a new Wine prefix. Needs mingw-w64-gcc.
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
x86_64-w64-mingw32-gcc -Wall -Wextra -Werror "$SOURCES/appinit-without-ole32.c" -luser32 -o "$WORK/appinit-without-ole32.exe"
x86_64-w64-mingw32-gcc -Wall -Wextra -Werror "$SOURCES/appinit-with-ole32.c" -luser32 -lole32 -o "$WORK/appinit-with-ole32.exe"
x86_64-w64-mingw32-gcc -Wall -Wextra -Werror "$SOURCES/native-win32-apis.c" -luser32 -lgdi32 -lshell32 -loleacc -luuid -o "$WORK/native-win32-apis-64.exe"
i686-w64-mingw32-gcc -Wall -Wextra -Werror "$SOURCES/native-win32-apis.c" -luser32 -lgdi32 -lshell32 -loleacc -luuid -o "$WORK/native-win32-apis-32.exe"

timeout 60 "$WINE" wineboot --init
cp --remove-destination "$SHIMS"/{ole32,ole32_wine,neodesk_compat_shim}.dll "$WINEPREFIX/drive_c/windows/system32/"
# A running session keeps the old file
"$WINESERVER" -k -w

# 1. Native Wine Win32 APIs (64-bit & 32-bit, zero AppInit or ole32 shim active)
for arch in 64 32; do
	if ! timeout 20 "$WINE" "$WORK/native-win32-apis-${arch}.exe" >/dev/null 2>&1; then
		printf 'WRONG native-win32-apis-%s\n' "$arch"
		timeout 20 "$WINE" "$WORK/native-win32-apis-${arch}.exe" 2>/dev/null || true
		exit 1
	fi
	echo "ok    native-win32-apis (${arch}-bit)"
done

# 2. Thread-safe ole32 shim load while CreateWindowExW runs concurrently
expected=$'shim loaded: 1\nthreads that crashed: 0'
for _ in 1 2 3; do
	printed="$(WINEDLLOVERRIDES=ole32=n,b timeout 20 "$WINE" "$WORK/window-threads.exe" 2>/dev/null | tr -d '\r' || true)"
	if [ "$printed" != "$expected" ]; then
		printf 'WRONG window-threads\n%s\n' "$printed"
		exit 1
	fi
done
echo "ok    window-threads"

# 3. AppInit_DLLs loads and activates neodesk_compat_shim.dll without ole32.dll and without leaving both passive (#198)
"$WINE" reg add 'HKLM\Software\Microsoft\Windows NT\CurrentVersion\Windows' /v AppInit_DLLs /t REG_SZ /d 'neodesk_compat_shim.dll' /f >/dev/null
"$WINE" reg add 'HKLM\Software\Microsoft\Windows NT\CurrentVersion\Windows' /v LoadAppInit_DLLs /t REG_DWORD /d 1 /f >/dev/null
"$WINESERVER" -k -w

expected_no_ole32='window 1, shim loaded 1, shim active 1, ole32 loaded 0'
printed="$(WINEDLLOVERRIDES=ole32=n,b timeout 20 "$WINE" "$WORK/appinit-without-ole32.exe" 2>/dev/null | tr -d '\r' || true)"
if [ "$printed" != "$expected_no_ole32" ]; then
	printf 'WRONG appinit-without-ole32\nexpected: %s\ngot:      %s\n' "$expected_no_ole32" "$printed"
	exit 1
fi
echo "ok    appinit-without-ole32"

expected_with_ole32='window 1, active instances 1, com ok 1'
printed="$(WINEDLLOVERRIDES=ole32=n,b timeout 20 "$WINE" "$WORK/appinit-with-ole32.exe" 2>/dev/null | tr -d '\r' || true)"
if [ "$printed" != "$expected_with_ole32" ]; then
	printf 'WRONG appinit-with-ole32\nexpected: %s\ngot:      %s\n' "$expected_with_ole32" "$printed"
	exit 1
fi
echo "ok    appinit-with-ole32"
