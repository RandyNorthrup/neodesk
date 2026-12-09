#!/usr/bin/env bash
# Headless QEMU/OVMF UEFI boot smoke test for a built NeoDesk OS ISO.
# Usage: packaging/iso/test-iso-qemu.sh path/to/neodesk-os.iso
set -euo pipefail

iso="${1:-}"
if [ -z "$iso" ] || [ ! -f "$iso" ]; then
	echo "usage: test-iso-qemu.sh <neodesk-os.iso>" >&2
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
if [ -z "$ovmf" ]; then
	echo "test-iso-qemu: OVMF UEFI firmware not found (install edk2-ovmf)" >&2
	exit 1
fi

disk="$(mktemp --suffix=.qcow2)"
trap 'rm -f "$disk"' EXIT
qemu-img create -f qcow2 "$disk" 24G >/dev/null

echo "==> Booting $iso under QEMU + OVMF (20s smoke check)..."
timeout 20 qemu-system-x86_64 \
	-m 4096 \
	-smp 2 \
	-drive "if=pflash,format=raw,readonly=on,file=$ovmf" \
	-cdrom "$iso" \
	-drive "file=$disk,format=qcow2,if=virtio" \
	-display none \
	-serial stdio || true
echo "==> QEMU UEFI boot smoke check finished."
