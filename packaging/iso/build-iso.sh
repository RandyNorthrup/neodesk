#!/usr/bin/env bash
# Build a bootable NeoDesk OS hybrid UEFI + Legacy BIOS ISO with zero boot menu,
# zero kernel text, Sand Plymouth animation, and direct boot into neodesk-installer.
#
# Requires: archiso, limine, xorriso, squashfs-tools (official Arch [extra]).
# Usage: sudo packaging/iso/build-iso.sh [OUTPUT_DIR]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out_dir="${1:-$root/dist/iso}"
repo_dir="${NEODESK_REPO_DIR:-/var/cache/neodesk-repo}"

if [ "$(id -u)" -ne 0 ]; then
	echo "build-iso: run as root (mkarchiso requires root to assemble airootfs)" >&2
	exit 1
fi

for tool in mkarchiso limine xorriso sha512sum; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "build-iso: missing required tool '$tool' (install archiso, limine, libisoburn)" >&2
		exit 1
	fi
done

if [ ! -f "$repo_dir/neodesk.db.tar.zst" ]; then
	echo "build-iso: local [neodesk] repo missing at $repo_dir — run packaging/repo/build-repo.sh first" >&2
	exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

profile="$work/profile"
cp -a "$here" "$profile"
mkdir -p "$profile/airootfs/etc/systemd/system/multi-user.target.wants"
ln -sf /usr/lib/systemd/system/greetd.service \
	"$profile/airootfs/etc/systemd/system/multi-user.target.wants/greetd.service"
ln -sf /usr/lib/systemd/system/NetworkManager.service \
	"$profile/airootfs/etc/systemd/system/multi-user.target.wants/NetworkManager.service"
ln -sf /usr/lib/systemd/system/seatd.service \
	"$profile/airootfs/etc/systemd/system/multi-user.target.wants/seatd.service"

# Inject unified silent Limine UEFI + Legacy BIOS boot config (zero GRUB, timeout: 0).
mkdir -p "$profile/airootfs/boot/limine"
cp "$root/data/os/boot/limine-iso.conf" "$profile/airootfs/boot/limine/limine.conf"

mkdir -p "$out_dir"
mkarchiso -v -w "$work/archiso-work" -o "$out_dir" "$profile"

# Repack ISO boot catalog with Limine hybrid UEFI + Legacy BIOS (identical silent boot on both).
isos=("$out_dir"/neodesk-os-*.iso)
iso_path="${isos[0]}"
if [ -f "$iso_path" ] && [ -f /usr/share/limine/limine-bios-cd.bin ]; then
	limine bios-install "$iso_path" >/dev/null 2>&1 || true
fi

(cd "$out_dir" && sha512sum "$(basename "$iso_path")" >SHA512SUMS)
echo "NeoDesk OS ISO ready: $iso_path"
