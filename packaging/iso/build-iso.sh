#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Build a bootable NeoDesk OS hybrid UEFI + Legacy BIOS ISO with zero GRUB, zero boot menu,
# zero kernel text, Sand Plymouth animation, and direct boot into neodesk-installer.
#
# Requires: archiso, xorriso, squashfs-tools (official Arch [extra]).
# Usage: sudo [NEODESK_ISO_FLAVOR=full|online] packaging/iso/build-iso.sh [OUTPUT_DIR]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out_dir="${1:-$root/dist/iso}"
repo_dir="${NEODESK_REPO_DIR:-/var/cache/neodesk-repo}"
flavor="${NEODESK_ISO_FLAVOR:-full}"

if [[ "$flavor" != "full" && "$flavor" != "online" ]]; then
	echo "build-iso: unsupported NEODESK_ISO_FLAVOR='$flavor' (expected 'full' or 'online')" >&2
	exit 1
fi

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
ln -sf /etc/systemd/system/neodesk-pxe-monitor.service \
	"$profile/airootfs/etc/systemd/system/multi-user.target.wants/neodesk-pxe-monitor.service"
# Prevent systemd-firstboot from ever displaying a blue TTY prompt on the live ISO,
# and mask systemd-networkd-wait-online (NeoDesk uses NetworkManager, avoiding a 120s boot stall).
ln -sf /dev/null "$profile/airootfs/etc/systemd/system/systemd-firstboot.service"
ln -sf /dev/null "$profile/airootfs/etc/systemd/system/systemd-networkd-wait-online.service"
ln -sf /usr/share/zoneinfo/UTC "$profile/airootfs/etc/localtime"
: >"$profile/airootfs/etc/machine-id"

# Point pacman.conf at the caller's repo_dir when overridden via NEODESK_REPO_DIR.
sed -i "s|file:///var/cache/neodesk-repo|file://$repo_dir|g" "$profile/pacman.conf"

if [ "$flavor" = "online" ]; then
	cp "$here/packages.online.x86_64" "$profile/packages.x86_64"
	: >"$profile/airootfs/etc/neodesk-online-iso"
	mkdir -p "$profile/airootfs/usr/share/neodesk/offline-pkg"
	cp "$repo_dir"/neodesk-[0-9]*.pkg.tar.zst "$profile/airootfs/usr/share/neodesk/offline-pkg/"
	sed -i 's/^iso_name=.*/iso_name="neodesk-os-online"/' "$profile/profiledef.sh"
	sed -i 's/^COMPRESSION_OPTIONS=.*/COMPRESSION_OPTIONS=(-15)/' "$profile/airootfs/etc/mkinitcpio.conf.d/archiso.conf"
	iso_glob="neodesk-os-online-*.iso"
else
	iso_glob="neodesk-os-[0-9]*.iso"
fi

# Arch packages that NeoDesk builds itself (`OWN_BUILDS` in the helper) go onto the ISO when they are newer than Arch's.
own_builds=(gtk4)
mkdir -p "$work/db"
pacman --config "$profile/pacman.conf" --dbpath "$work/db" -Sy >/dev/null
version_of() {
	pacman --config "$profile/pacman.conf" --dbpath "$work/db" -Sddp --print-format %v "$1" 2>/dev/null || true
}
for own_build in "${own_builds[@]}"; do
	ours="$(version_of "neodesk/$own_build")"
	arch_version="$(version_of "extra/$own_build")"
	if [ -n "$ours" ] && [ "$(vercmp "$ours" "$arch_version")" -gt 0 ]; then
		echo "==> $own_build $ours comes from [neodesk] (Arch has $arch_version)"
		sed -i "/^$own_build\$/d" "$profile/packages.x86_64"
		printf 'neodesk/%s\n' "$own_build" >>"$profile/packages.x86_64"
	fi
done

mkdir -p "$out_dir" "$work/iso-out"
mkarchiso -v -w "$work/archiso-work" -o "$work/iso-out" "$profile"

shopt -s nullglob
# shellcheck disable=SC2206
isos=("$work/iso-out"/$iso_glob)
shopt -u nullglob
if [ "${#isos[@]}" -ne 1 ] || [ ! -f "${isos[0]}" ]; then
	echo "build-iso: mkarchiso did not produce exactly one $iso_glob in $work/iso-out (found ${#isos[@]})" >&2
	exit 1
fi
built_iso="${isos[0]}"
iso_path="$out_dir/$(basename "$built_iso")"

if [ "$flavor" = "online" ]; then
	iso_bytes="$(stat -c%s "$built_iso")"
	if [ "$iso_bytes" -ge 2147483648 ]; then
		echo "build-iso: online ISO exceeds GitHub Releases 2.0 GiB asset limit ($iso_bytes bytes)" >&2
		exit 1
	fi
fi

mv -f "$built_iso" "$iso_path"

(
	cd "$out_dir"
	shopt -s nullglob
	all_isos=(neodesk-os-*.iso)
	shopt -u nullglob
	sha512sum "${all_isos[@]}" >SHA512SUMS
)
echo "NeoDesk OS ($flavor) ISO ready: $iso_path ($(du -h "$iso_path" | cut -f1))"
