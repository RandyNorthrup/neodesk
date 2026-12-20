#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Headless QEMU UEFI (OVMF) + Legacy BIOS (SeaBIOS) boot smoke test for a built NeoDesk OS ISO.
# Usage: packaging/iso/test-iso-qemu.sh [--mode uefi|bios|both] path/to/neodesk-os.iso
set -euo pipefail

mode="both"
if [ "${1:-}" = "--mode" ]; then
	mode="${2:-both}"
	shift 2
fi

iso="${1:-}"
if [ -z "$iso" ] || [ ! -f "$iso" ]; then
	echo "usage: test-iso-qemu.sh [--mode uefi|bios|both] <neodesk-os.iso>" >&2
	exit 2
fi

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
	echo "test-iso-qemu: qemu-system-x86_64 not installed" >&2
	exit 1
fi

ovmf=""
for candidate in /usr/share/edk2/x64/OVMF_CODE.4m.fd /usr/share/edk2-ovmf/x64/OVMF_CODE.fd; do
	if [ -f "$candidate" ]; then
		ovmf="$candidate"
		break
	fi
done

disk="$(mktemp --suffix=.raw)"
trap 'rm -f "$disk"' EXIT
truncate -s 24G "$disk"

accel_args=()
if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
	accel_args=(-enable-kvm -cpu host)
fi

run_boot_test() {
	local fw="$1"
	local fw_args=()
	if [ "$fw" = "uefi" ]; then
		if [ -z "$ovmf" ]; then
			echo "test-iso-qemu: OVMF UEFI firmware not found (install edk2-ovmf)" >&2
			exit 1
		fi
		fw_args=(-drive "if=pflash,format=raw,readonly=on,file=$ovmf")
	fi
	echo "==> Booting $iso in $fw mode under QEMU (20s smoke check)..."
	timeout 20 qemu-system-x86_64 \
		"${accel_args[@]}" \
		-m 2048 \
		-smp 2 \
		-vga std \
		"${fw_args[@]}" \
		-cdrom "$iso" \
		-drive "file=$disk,format=raw,if=virtio" \
		-boot d \
		-display none \
		-serial stdio </dev/null || true
	echo "==> QEMU $fw smoke check finished."
}

case "$mode" in
uefi) run_boot_test uefi ;;
bios) run_boot_test bios ;;
both)
	run_boot_test uefi
	run_boot_test bios
	;;
*)
	echo "test-iso-qemu: invalid --mode '$mode' (expected uefi, bios, or both)" >&2
	exit 2
	;;
esac
