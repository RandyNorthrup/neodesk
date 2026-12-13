#!/usr/bin/env bash
# Build a bootable NeoDesk OS hybrid UEFI + Legacy BIOS ISO with zero GRUB, zero boot menu,
# zero kernel text, Sand Plymouth animation, and direct boot into neodesk-installer.
#
# Requires: archiso, xorriso, squashfs-tools (official Arch [extra]).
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

for tool in mkarchiso xorriso sha512sum; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "build-iso: missing required tool '$tool' (install archiso, libisoburn)" >&2
		exit 1
	fi
done

if [ ! -f "$repo_dir/neodesk.db.tar.zst" ]; then
	echo "build-iso: local [neodesk] repo missing at $repo_dir — run packaging/repo/build-repo.sh first" >&2
	exit 1
fi

work="$(mktemp -d -p "${TMPDIR:-/var/tmp}" neodesk-iso-XXXXXX)"
trap 'rm -rf "$work"' EXIT

profile="$work/profile"
cp -a "$here" "$profile"
mkdir -p "$profile/airootfs/etc/systemd/system/multi-user.target.wants" \
	"$profile/airootfs/etc/systemd/system/greetd.service.d" \
	"$profile/airootfs/etc/systemd/system/plymouth-quit-wait.service.d" \
	"$profile/airootfs/home/live" \
	"$profile/airootfs/root"
ln -sf /usr/lib/systemd/system/greetd.service \
	"$profile/airootfs/etc/systemd/system/display-manager.service"
cp "$root/data/greetd/greetd-silent.conf" \
	"$profile/airootfs/etc/systemd/system/greetd.service.d/10-neodesk-silent.conf"
cp "$root/data/greetd/plymouth-quit-wait-neodesk.conf" \
	"$profile/airootfs/etc/systemd/system/plymouth-quit-wait.service.d/10-neodesk-greetd.conf"
ln -sf /usr/lib/systemd/system/NetworkManager.service \
	"$profile/airootfs/etc/systemd/system/multi-user.target.wants/NetworkManager.service"
ln -sf /usr/lib/systemd/system/seatd.service \
	"$profile/airootfs/etc/systemd/system/multi-user.target.wants/seatd.service"
# Prevent systemd-firstboot from ever displaying a blue TTY prompt on the live ISO.
ln -sf /dev/null "$profile/airootfs/etc/systemd/system/systemd-firstboot.service"
ln -sf /usr/share/zoneinfo/UTC "$profile/airootfs/etc/localtime"
: >"$profile/airootfs/etc/machine-id"

# Point pacman.conf at the caller's repo_dir when overridden via NEODESK_REPO_DIR.
sed -i "s|file:///var/cache/neodesk-repo|file://$repo_dir|g" "$profile/pacman.conf"

mkdir -p "$out_dir"
mkarchiso -v -w "$work/archiso-work" -o "$out_dir" "$profile"

isos=("$out_dir"/neodesk-os-*.iso)
iso_path="${isos[0]}"
if [ ! -f "$iso_path" ]; then
	echo "build-iso: mkarchiso did not produce neodesk-os-*.iso in $out_dir" >&2
	exit 1
fi

(cd "$out_dir" && sha512sum "$(basename "$iso_path")" >SHA512SUMS)
echo "NeoDesk OS ISO ready: $iso_path"
