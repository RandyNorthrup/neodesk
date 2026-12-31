#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Build the package from the current commit in a clean Arch container, install it, run namcap and smoke-test it.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/../.." && pwd)
# Pinned by digest (same image as CI); refresh deliberately with the CI workflow.
image=${CONTAINER_IMAGE:-mirror.gcr.io/library/archlinux@sha256:fa2d4ce3310ddd90a4208e5168be8ad367da5129af1245f38fd2d803bcbe3239}
version=$(sed -n 's/^pkgver=//p' "$here/PKGBUILD")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cp "$here/PKGBUILD" "$here/neodesk.install" "$work/"
mkdir -p "$work/neodesk-keyring"
cp "$root/packaging/repo/neodesk-keyring/neodesk.gpg" \
	"$root/packaging/repo/neodesk-keyring/neodesk-trusted" \
	"$root/packaging/repo/neodesk-keyring/neodesk-revoked" \
	"$work/neodesk-keyring/"
git -C "$root" archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk-$version.tar.gz" HEAD

# The build runs as a fresh "builder" user that owns /build; on exit (pass or fail) the files go back to whoever
# ran this script, or the trap above cannot remove them when the caller's uid differs from builder's (CI's runner).
docker run --rm -e HOST_IDS="$(id -u):$(id -g)" -v "$work:/build" "$image" bash -euo pipefail -c '
	trap "chown -R $HOST_IDS /build" EXIT
	cd /build
	# Register the signed [neodesk] repository (committed keyring) and [multilib] so
	# android-translation-layer-neodesk and wine/gaming runtime deps resolve in clean Arch containers.
	install -Dm644 /build/neodesk-keyring/neodesk.gpg /usr/share/pacman/keyrings/neodesk.gpg
	install -Dm644 /build/neodesk-keyring/neodesk-trusted /usr/share/pacman/keyrings/neodesk-trusted
	install -Dm644 /build/neodesk-keyring/neodesk-revoked /usr/share/pacman/keyrings/neodesk-revoked
	pacman-key --init >/dev/null
	pacman-key --populate archlinux neodesk >/dev/null
	printf "\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n" >>/etc/pacman.conf
	printf "\n[neodesk]\nSigLevel = Required DatabaseRequired\nServer = https://neodesk-updates.objectipy.workers.dev/stable/\$arch\n" >>/etc/pacman.conf
	# shellcheck disable=SC1091
	deps=$(source PKGBUILD && echo "${depends[*]} ${depends_x86_64[*]} ${makedepends[*]}")
	# shellcheck disable=SC2086
	# Full upgrade inside the disposable container: Arch does not support partial upgrades.
	for attempt in 1 2 3; do
		pacman -Syu --noconfirm --needed --disable-download-timeout namcap $deps >/dev/null && break
		[ "$attempt" -eq 3 ] && exit 1
		sleep 5
	done
	useradd -m builder
	chown -R builder /build
	su builder -c "CARGO_BUILD_JOBS=2 makepkg --noconfirm"
	# the package itself, not the neodesk-debug package that the "debug" option of makepkg.conf splits off beside it
	pkg=$(ls neodesk-[0-9]*.pkg.tar.zst)
	pacman -U --noconfirm "$pkg" >/dev/null
	namcap PKGBUILD
	namcap_out=$(namcap "$pkg")
	echo "$namcap_out"
	if grep -q " E: " <<<"$namcap_out"; then echo "namcap reported errors" >&2; exit 1; fi
	neodesk --version
	neodesk --help | grep -q "NeoDesk"
	neodesk store --help | grep -q "App Store"
	HOME=/tmp/h XDG_RUNTIME_DIR=/tmp neodesk config check
	test -f /usr/lib/systemd/user/neodesk-session.target
	test -f /usr/lib/systemd/user/neodesk-warm.service
	test -f /usr/lib/systemd/user/neodesk-bar.service
	test -f /usr/lib/systemd/user/neodesk-explorer.service
	test -f /usr/lib/systemd/user-preset/80-neodesk.preset
	test -f /usr/lib/udev/rules.d/60-neodesk-ioschedulers.rules
	test -f /usr/lib/udev/rules.d/61-neodesk-power-perf.rules
	test -f /usr/lib/udev/rules.d/71-neodesk-rgb-peripherals.rules
	test -f /usr/lib/modprobe.d/90-neodesk-usb-storage-quirks.conf
	test -x /usr/lib/neodesk/neodesk-cpu-epp
	test -f /usr/lib/tmpfiles.d/99-neodesk-perf.conf
	test -f /usr/lib/environment.d/90-neodesk-perf.conf
	grep -q "QT_QPA_PLATFORM=wayland;xcb" /usr/lib/environment.d/90-neodesk-perf.conf
	grep -q "WINEBOOT_HIDE_DIALOG=1" /usr/lib/environment.d/90-neodesk-perf.conf
	test -f /usr/lib/systemd/system/seatd.service.d/10-neodesk.conf
	grep -q "ReadWritePaths=/run" /usr/lib/systemd/system/seatd.service.d/10-neodesk.conf
	test -f /usr/share/drirc.d/99-neodesk-vulkan.conf
	test -f /usr/share/pipewire/pipewire.conf.d/10-neodesk-audio.conf
	grep -q "default.clock.allowed-rates" /usr/share/pipewire/pipewire.conf.d/10-neodesk-audio.conf
	grep -q "compression-algorithm = lz4" /usr/lib/systemd/zram-generator.conf.d/99-neodesk.conf
	grep -q "kernel.split_lock_mitigate = 0" /usr/lib/sysctl.d/99-neodesk-gaming.conf
	test -f /usr/share/applications/org.neodesk.PowerShell.desktop
	test -f /usr/share/mime/packages/neodesk-powershell.xml
	test -f /usr/share/neodesk/os/neodesk-profile.ps1
	test -f /usr/share/neodesk/os/neodesk-choco-helpers.psm1
	test -f /etc/xdg/autostart/neodesk-setup.desktop
	test -x /usr/bin/neodesk-store
	test -x /usr/bin/neodesk-compat
	test -x /usr/bin/android-translation-layer
	test -L /usr/bin/winget
	test -L /usr/bin/choco
	HOME=/tmp/h XDG_RUNTIME_DIR=/tmp /usr/bin/winget --version | grep -q "neodesk"
	HOME=/tmp/h XDG_RUNTIME_DIR=/tmp /usr/bin/choco --version | grep -q "neodesk"
	test -x /usr/lib/neodesk/neodesk-helper
	test -f /usr/share/polkit-1/actions/org.neodesk.helper.policy
	neodesk setup --check-components
	! pacman -Q python-gobject >/dev/null 2>&1
	# Installed helper refuses a bad request without doing anything (exit 2).
	set +e; /usr/lib/neodesk/neodesk-helper remove-package "x; rm -rf /"; status=$?; set -e
	test "$status" -eq 2
	HOME=/tmp/h XDG_RUNTIME_DIR=/tmp neodesk theme list | grep -q "rose-gold"
	echo "package check passed"
'
