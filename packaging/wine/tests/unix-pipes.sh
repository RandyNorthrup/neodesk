#!/bin/bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
#
# Compares what Wine answers about pipes, sockets, files and the null device with Windows 11 (issue #187).
# Usage: unix-pipes.sh [wine]
set -euo pipefail

wine=${1:-wine}
work=$(mktemp -d "${XDG_CACHE_HOME:-$HOME/.cache}/unix-pipes.XXXXXX")
export WINEPREFIX=$work/prefix WINEDEBUG=-all
trap '"$(dirname "$(command -v "$wine")")/wineserver" -k || true; rm -rf "$work"' EXIT
x86_64-w64-mingw32-gcc -Wall -Wextra -Werror "$(dirname "$0")/unix-pipes.c" -o "$work/test.exe"

run() { "$wine" "$work/test.exe" "Z:${work//\//\\}\\$1.txt" >/dev/null; }

run null 2>/dev/null
run file 2>"$work/stream"
{ run pipe 2>&1 1>&3 | cat; } 3>/dev/null
python3 - "$wine" "$work/test.exe" "Z:${work//\//\\}\\socket.txt" <<'P'
import socket
import subprocess
import sys

ours, theirs = socket.socketpair()
subprocess.run(sys.argv[1:], stdout=subprocess.DEVNULL, stderr=theirs, check=True)
P

failed=0
check() {
	local got
	got=$(tr -d '\r' <"$work/$1.txt")
	if [ "$got" = "$2" ]; then
		echo "ok    $1: $got"
	else
		echo "WRONG $1: $got, Windows 11 says $2"
		failed=1
	fi
}
# Read from Windows 11 with the same program. A socket has no counterpart there and has to behave like a pipe.
check null "type=2 set=1 info=87 state=87"
check file "type=1 set=87 info=87 state=87"
check pipe "type=3 set=0 info=0 state=0"
check socket "type=3 set=0 info=0 state=0"
exit "$failed"
