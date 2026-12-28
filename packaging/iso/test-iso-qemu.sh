#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Automated QEMU boot & live-installer visual verification for a NeoDesk OS ISO.
#
# Modes:
#   uefi         UEFI (OVMF) + standard VGA boot test
#   bios         Legacy BIOS (SeaBIOS) + standard VGA boot test
#   vbox-compat  UEFI (OVMF) + non-AVX2 CPU (`qemu64`) + 3D-off VirtIO-GPU (`-vga virtio`) —
#                directly reproduces and guards against Issues #105 and #106.
#   both         uefi + bios (default)
#   all          uefi + bios + vbox-compat
#
# Usage: packaging/iso/test-iso-qemu.sh [--mode uefi|bios|vbox-compat|both|all] [--wait SECS] [--out-dir DIR] <neodesk-os.iso>
set -euo pipefail

mode="both"
wait_secs="85"
out_dir=""
while [ $# -gt 0 ]; do
	case "$1" in
	--mode)
		mode="${2:-}"
		shift 2
		;;
	--wait)
		wait_secs="${2:-85}"
		shift 2
		;;
	--out-dir)
		out_dir="${2:-}"
		shift 2
		;;
	-*)
		echo "test-iso-qemu: unknown flag '$1'" >&2
		exit 2
		;;
	*)
		break
		;;
	esac
done

iso="${1:-}"
if [ -z "$iso" ] || [ ! -f "$iso" ]; then
	echo "usage: test-iso-qemu.sh [--mode uefi|bios|vbox-compat|both|all] [--wait SECS] [--out-dir DIR] <neodesk-os.iso>" >&2
	exit 2
fi

for tool in qemu-system-x86_64 python3; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "test-iso-qemu: required tool '$tool' not installed" >&2
		exit 1
	fi
done

ovmf=""
for candidate in \
	/usr/share/edk2/x64/OVMF_CODE.4m.fd \
	/usr/share/edk2-ovmf/x64/OVMF_CODE.fd \
	/usr/share/OVMF/OVMF_CODE_4M.fd \
	/usr/share/OVMF/OVMF_CODE.fd; do
	if [ -f "$candidate" ]; then
		ovmf="$candidate"
		break
	fi
done

work="$(mktemp -d -p "${TMPDIR:-/var/tmp}" neodesk-qemu-test-XXXXXX)"
qpid=""
cleanup() {
	if [ -n "$qpid" ]; then
		kill "$qpid" 2>/dev/null || true
		wait "$qpid" 2>/dev/null || true
	fi
	rm -rf "$work"
}
trap cleanup EXIT

disk="$work/disk.raw"
truncate -s 24G "$disk"

screendump_and_verify() {
	local sock="$1"
	local ppm="$2"
	local label="$3"
	python3 - "$sock" "$ppm" "$label" <<'PY'
import os, socket, sys, time

sock_path, ppm_path, label = sys.argv[1:4]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(10)
s.connect(sock_path)
s.sendall(f"screendump {ppm_path}\n".encode())
time.sleep(1.0)
s.close()

if not os.path.isfile(ppm_path) or os.path.getsize(ppm_path) < 1024:
    sys.exit(f"test-iso-qemu ({label}): screendump missing or empty")

with open(ppm_path, "rb") as f:
    magic = f.readline().strip()
    if magic != b"P6":
        sys.exit(f"test-iso-qemu ({label}): unexpected PPM format {magic!r}")
    dims = f.readline()
    while dims.startswith(b"#"):
        dims = f.readline()
    w, h = map(int, dims.split())
    _maxv = f.readline()
    pixels = f.read()

total = w * h
if total == 0 or len(pixels) < total * 3:
    sys.exit(f"test-iso-qemu ({label}): truncated framebuffer {w}x{h}")

# Sample across the whole framebuffer to verify the graphical installer surface rendered
# (distinct non-black background/card pixels; neither solid black nor bare white-on-black TTY text).
step = max(1, total // 12000)
non_black = 0
mid_tone = 0  # installer frosted-glass backdrop/card uses mid-tone slate/sand RGB (15..200)
sampled = 0
for idx in range(0, total, step):
    base = idx * 3
    r, g, b = pixels[base], pixels[base + 1], pixels[base + 2]
    sampled += 1
    if r > 8 or g > 8 or b > 8:
        non_black += 1
    if 16 <= r <= 180 and 18 <= g <= 185 and 22 <= b <= 195:
        mid_tone += 1

non_black_pct = (non_black * 100.0) / sampled
mid_tone_pct = (mid_tone * 100.0) / sampled
print(f"==> [{label}] framebuffer {w}x{h}: non_black={non_black_pct:.1f}% mid_tone={mid_tone_pct:.1f}%")
if non_black_pct < 25.0 or mid_tone_pct < 20.0:
    sys.exit(
        f"test-iso-qemu ({label}): installer GUI did not render "
        f"(non_black={non_black_pct:.1f}%, mid_tone={mid_tone_pct:.1f}% — stuck on splash, blank screen, or TTY text)"
    )
PY
}

run_boot_test() {
	local fw="$1"
	local fw_args=()
	local cpu_args=()
	local vga_args=(-vga std)

	if [ "$fw" = "uefi" ] || [ "$fw" = "vbox-compat" ]; then
		if [ -z "$ovmf" ]; then
			echo "test-iso-qemu: OVMF UEFI firmware not found (install edk2-ovmf)" >&2
			exit 1
		fi
		fw_args=(-drive "if=pflash,format=raw,readonly=on,file=$ovmf")
	fi

	if [ "$fw" = "vbox-compat" ]; then
		# Non-AVX2 baseline x86-64 CPU + 3D-off KMS GPU (`-vga virtio` without virgl 3D;
		# QEMU's legacy `-vga vmware` lacks SVGA pitchlock and fails Linux 7.x vmwgfx probe with -ENOSYS).
		if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
			cpu_args=(-enable-kvm -cpu qemu64)
		else
			cpu_args=(-cpu qemu64)
		fi
		vga_args=(-vga virtio)
	elif [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
		cpu_args=(-enable-kvm -cpu host)
	fi

	local sock="$work/mon-${fw}.sock"
	local qlog="$work/qemu-${fw}.log"
	local ppm="$work/screen-${fw}.ppm"
	rm -f "$sock" "$ppm"

	echo "==> Booting $iso in '$fw' mode under QEMU (waiting up to ${wait_secs}s for installer GUI)..."
	qemu-system-x86_64 \
		"${cpu_args[@]}" \
		-m 2048 \
		-smp 2 \
		"${vga_args[@]}" \
		"${fw_args[@]}" \
		-cdrom "$iso" \
		-drive "file=$disk,format=raw,if=virtio" \
		-boot d \
		-display none \
		-monitor "unix:$sock,server,nowait" \
		</dev/null >"$qlog" 2>&1 &
	qpid=$!

	for _ in 1 2 3 4 5 6 7 8 9 10; do
		[ -S "$sock" ] && break
		sleep 0.5
	done
	if ! kill -0 "$qpid" 2>/dev/null; then
		echo "test-iso-qemu ($fw): QEMU exited prematurely:" >&2
		cat "$qlog" >&2
		exit 1
	fi

	# Poll every 10s after 40s so fast boots pass immediately while slower non-AVX2/software boots finish cleanly.
	local elapsed=0
	local verified=0
	while [ "$elapsed" -lt "$wait_secs" ]; do
		sleep 10
		elapsed=$((elapsed + 10))
		if ! kill -0 "$qpid" 2>/dev/null; then
			echo "test-iso-qemu ($fw): QEMU crashed during boot:" >&2
			cat "$qlog" >&2
			exit 1
		fi
		if [ "$elapsed" -ge 40 ]; then
			if screendump_and_verify "$sock" "$ppm" "$fw" 2>/dev/null; then
				verified=1
				break
			fi
		fi
	done

	if [ "$verified" -ne 1 ]; then
		# Final check with full diagnostics printed on failure.
		screendump_and_verify "$sock" "$ppm" "$fw"
	fi

	if [ -n "$out_dir" ] && [ -s "$ppm" ]; then
		mkdir -p "$out_dir"
		if command -v ffmpeg >/dev/null 2>&1; then
			ffmpeg -y -loglevel error -i "$ppm" "$out_dir/qemu-${fw}.png"
		else
			cp -f "$ppm" "$out_dir/qemu-${fw}.ppm"
		fi
	fi

	kill "$qpid" 2>/dev/null || true
	wait "$qpid" 2>/dev/null || true
	qpid=""
	echo "==> QEMU '$fw' live installer GUI verification PASSED."
}

case "$mode" in
uefi) run_boot_test uefi ;;
bios) run_boot_test bios ;;
vbox-compat) run_boot_test vbox-compat ;;
both)
	run_boot_test uefi
	run_boot_test bios
	;;
all)
	run_boot_test uefi
	run_boot_test bios
	run_boot_test vbox-compat
	;;
*)
	echo "test-iso-qemu: invalid --mode '$mode' (expected uefi, bios, vbox-compat, both, or all)" >&2
	exit 2
	;;
esac
