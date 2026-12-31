#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Build the signed [neodesk] Arch Linux Pacman repository containing `neodesk`,
# `win11-icon-theme-neodesk`, and `ost-bin`, with SHA-512 checksums + optional
# GPG & NIST FIPS 204 ML-DSA-87 (OpenSSL 3.6+) post-quantum signatures.
#
# Usage: packaging/repo/build-repo.sh [OUTPUT_DIR]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out_dir="${1:-$root/dist/repo}"
mkdir -p "$out_dir"
out_dir="$(realpath "$out_dir")"

if [ "$(id -u)" -eq 0 ]; then
	echo "build-repo: run as a normal user (makepkg refuses root)" >&2
	exit 1
fi

if [ "${NEODESK_REQUIRE_SIGNING:-0}" = "1" ] && [ -z "${NEODESK_GPG_KEY:-}" ]; then
	echo "build-repo: NEODESK_REQUIRE_SIGNING=1 requires NEODESK_GPG_KEY" >&2
	exit 1
fi

work="$(mktemp -d -p "${TMPDIR:-/var/tmp}" neodesk-repo-XXXXXX)"
trap 'rm -rf "$work"' EXIT

version="$(sed -n 's/^pkgver=//p' "$root/packaging/arch/PKGBUILD")"
pkgrel="$(sed -n 's/^pkgrel=//p' "$root/packaging/arch/PKGBUILD")"

echo "==> Building neodesk ($version) Arch package..."
mkdir -p "$work/neodesk"
cp "$root/packaging/arch/PKGBUILD" "$root/packaging/arch/neodesk.install" "$work/neodesk/"
if git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
	git -C "$root" archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk/neodesk-$version.tar.gz" HEAD
else
	tar --exclude='.git' --exclude='target' --exclude='dist' --exclude='.venv' \
		--transform="s,^\.,neodesk-$version," \
		-czf "$work/neodesk/neodesk-$version.tar.gz" -C "$root" .
fi
(
	cd "$work/neodesk"
	CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" makepkg --syncdeps --noconfirm
)

echo "==> Building neodesk-live ($version-$pkgrel) lean online-ISO package..."
mkdir -p "$work/neodesk-live"
cp "$root/packaging/repo/neodesk-live/PKGBUILD" "$root/packaging/arch/neodesk.install" "$work/neodesk-live/"
sed -i -e "s/^pkgver=.*/pkgver=$version/" -e "s/^pkgrel=.*/pkgrel=$pkgrel/" "$work/neodesk-live/PKGBUILD"
cp "$work"/neodesk/neodesk-[0-9]*.pkg.tar.zst "$work/neodesk-live/"
(cd "$work/neodesk-live" && makepkg --nodeps --noconfirm)

echo "==> Building win11-icon-theme-neodesk Arch package..."
mkdir -p "$work/win11-icons"
cp "$root/packaging/win11-icons/PKGBUILD" "$work/win11-icons/"
(cd "$work/win11-icons" && makepkg --syncdeps --noconfirm)

echo "==> Building powershell-neodesk Arch package..."
mkdir -p "$work/powershell"
cp "$root/packaging/powershell/PKGBUILD" "$root/packaging/powershell/powershell-neodesk.install" "$work/powershell/"
(cd "$work/powershell" && makepkg --syncdeps --noconfirm)

echo "==> Building plangothic-fonts-neodesk Arch package..."
mkdir -p "$work/plangothic"
cp "$root/packaging/plangothic/PKGBUILD" "$root/packaging/plangothic/90-plangothic-fallback.conf" "$work/plangothic/"
(cd "$work/plangothic" && makepkg --syncdeps --noconfirm)

echo "==> Building ggml-rpc-neodesk Arch package (Thunderbolt Cluster LLM RPC backend & server)..."
mkdir -p "$work/ggml-rpc"
cp "$root/packaging/ggml-rpc/PKGBUILD" "$work/ggml-rpc/"
(cd "$work/ggml-rpc" && makepkg --syncdeps --noconfirm)

if [ -f "$root/packaging/repo/neodesk-keyring/neodesk.gpg" ] || [ -n "${NEODESK_GPG_KEY:-}" ]; then
	echo "==> Building neodesk-keyring Arch package..."
	mkdir -p "$work/neodesk-keyring"
	cp "$root/packaging/repo/neodesk-keyring/PKGBUILD" \
		"$root/packaging/repo/neodesk-keyring/neodesk-keyring.install" \
		"$work/neodesk-keyring/"
	if [ -f "$root/packaging/repo/neodesk-keyring/neodesk.gpg" ]; then
		cp "$root/packaging/repo/neodesk-keyring/neodesk.gpg" \
			"$root/packaging/repo/neodesk-keyring/neodesk-trusted" \
			"$root/packaging/repo/neodesk-keyring/neodesk-revoked" \
			"$root/packaging/repo/neodesk-keyring/neodesk-mldsa87.pub" \
			"$work/neodesk-keyring/"
	else
		gpg --export "$NEODESK_GPG_KEY" >"$work/neodesk-keyring/neodesk.gpg"
		printf '%s:4:\n' "$NEODESK_GPG_KEY" >"$work/neodesk-keyring/neodesk-trusted"
		: >"$work/neodesk-keyring/neodesk-revoked"
		cp "$root/packaging/repo/neodesk-keyring/neodesk-mldsa87.pub" "$work/neodesk-keyring/"
	fi
	(cd "$work/neodesk-keyring" && makepkg --nodeps --noconfirm)
fi

if [ "${NEODESK_BUILD_WINE:-0}" = "1" ]; then
	echo "==> Building wine-neodesk Arch package (Neutron Wine 11.10-272 + NeoDesk patches + clean-room mspatcha)..."
	mkdir -p "$work/wine-neodesk"
	cp "$root/packaging/wine/PKGBUILD" "$root/packaging/wine/ATTRIBUTION.md" "$work/wine-neodesk/"
	cp -R "$root/packaging/wine/patches" "$work/wine-neodesk/"
	cp -R "$root/packaging/compat/windows-shims" "$work/wine-neodesk/"
	cp -R "$root/data/os/fonts/neodesk-win" "$work/wine-neodesk/"
	(
		cd "$work/wine-neodesk"
		CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" makepkg --syncdeps --noconfirm
	)
fi

if [ "${NEODESK_BUILD_MESA:-0}" = "1" ]; then
	echo "==> Building opencl-mesa-neodesk Arch package (Mesa Rusticl with iris/NIR/brw root fixes)..."
	mkdir -p "$work/opencl-mesa-neodesk"
	cp "$root/packaging/mesa/PKGBUILD" "$work/opencl-mesa-neodesk/"
	cp -R "$root/packaging/mesa/patches" "$work/opencl-mesa-neodesk/"
	(
		cd "$work/opencl-mesa-neodesk"
		CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" makepkg --syncdeps --noconfirm
	)
fi

if [ "${NEODESK_BUILD_DARLING:-0}" = "1" ]; then
	echo "==> Building darling-neodesk Arch split packages (direct-on-Linux macOS runtime, #185)..."
	mkdir -p "$work/darling-neodesk"
	cp \
		"$root/packaging/darling/PKGBUILD" \
		"$root/packaging/darling/darling.install" \
		"$root/packaging/darling/01-darlingserver-calendar-clock-init.patch" \
		"$root/packaging/darling/appkit_neodesk_overlay.m" \
		"$root/packaging/darling/coreservices_neodesk_overlay.c" \
		"$root/packaging/darling/mediaplayer_neodesk_overlay.m" \
		"$root/packaging/darling/mps_neodesk_overlay.m" \
		"$root/packaging/darling/safariservices_neodesk_overlay.m" \
		"$work/darling-neodesk/"
	(
		cd "$work/darling-neodesk"
		makepkg --syncdeps --noconfirm
	)
fi

# Pinned audited AUR commit SHAs for optional DisplayLink rebuilds (`C-1` — never build unpinned AUR HEAD).
EVDI_AUR_COMMIT="9f1f2b56b06cd24b89ff8411cec96122eb6f157b"
DISPLAYLINK_AUR_COMMIT="8b49499d8f59f494c3b28580c5a361fd66ca0a9a"

if [ "${NEODESK_BUILD_DISPLAYLINK:-0}" = "1" ]; then
	for dl_pkg in evdi-dkms displaylink; do
		expected_sha="$EVDI_AUR_COMMIT"
		[ "$dl_pkg" = "displaylink" ] && expected_sha="$DISPLAYLINK_AUR_COMMIT"
		echo "==> Building pinned ${dl_pkg} (${expected_sha:0:12}) Arch package for DisplayLink docks..."
		git clone "https://aur.archlinux.org/${dl_pkg}.git" "$work/$dl_pkg"
		git -C "$work/$dl_pkg" checkout --detach "$expected_sha"
		actual_sha="$(git -C "$work/$dl_pkg" rev-parse HEAD)"
		if [ "$actual_sha" != "$expected_sha" ]; then
			echo "build-repo: ${dl_pkg} commit mismatch (expected $expected_sha, got $actual_sha)" >&2
			exit 1
		fi
		(
			cd "$work/$dl_pkg"
			makepkg --nodeps --noconfirm
		)
	done
fi

echo "==> Resolving latest RandyNorthrup/ost release for ost-bin..."
ost_tag="$(curl -fsSL --retry 4 --retry-delay 3 --retry-all-errors https://api.github.com/repos/RandyNorthrup/ost/releases/latest | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
if [[ ! "$ost_tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-.][A-Za-z0-9.]+)?$ ]]; then
	echo "build-repo: unexpected RandyNorthrup/ost release tag: '$ost_tag'" >&2
	exit 1
fi
ost_ver="${ost_tag#v}"
ost_asset="OST-${ost_ver}-x86_64.AppImage"
ost_base="https://github.com/RandyNorthrup/ost/releases/download/${ost_tag}"
mkdir -p "$work/ost-bin"
# Use the audited in-repo PKGBUILD template instead of executing remote unverified PKGBUILDs (`C-1`).
cp "$root/packaging/ost-bin/PKGBUILD" "$work/ost-bin/PKGBUILD"
ost_sha256="$(curl -fsSL --retry 4 --retry-delay 3 --retry-all-errors "${ost_base}/SHA256SUMS" | awk -v asset="$ost_asset" '$2 == asset { print $1; exit }')"
if [[ ! "$ost_sha256" =~ ^[0-9a-f]{64}$ ]]; then
	echo "build-repo: missing or invalid SHA-256 for $ost_asset in RandyNorthrup/ost $ost_tag SHA256SUMS" >&2
	exit 1
fi
sed -i -e "s/^pkgver=.*/pkgver=${ost_ver}/" -e "s/^sha256sums_x86_64=.*/sha256sums_x86_64=('${ost_sha256}')/" "$work/ost-bin/PKGBUILD"
echo "==> Building ost-bin ($ost_ver) Arch package using audited in-repo PKGBUILD..."
(cd "$work/ost-bin" && makepkg --nodeps --noconfirm)

echo "==> Resolving latest official Google Chrome Stable release..."
chrome_meta="$(curl -fsSL --retry 4 --retry-delay 3 --retry-all-errors https://dl.google.com/linux/chrome/deb/dists/stable/main/binary-amd64/Packages | awk '/^Package: google-chrome-stable$/{p=1} p{print} p && /^$/{exit}')"
chrome_deb_ver="$(printf '%s\n' "$chrome_meta" | awk '/^Version:/{print $2; exit}')"
chrome_ver="${chrome_deb_ver%-*}"
chrome_sha256="$(printf '%s\n' "$chrome_meta" | awk '/^SHA256:/{print $2; exit}')"
if [[ ! "$chrome_ver" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || [[ ! "$chrome_sha256" =~ ^[0-9a-f]{64}$ ]]; then
	echo "build-repo: failed to resolve google-chrome-stable metadata (ver='$chrome_ver' sha256='$chrome_sha256')" >&2
	exit 1
fi
mkdir -p "$work/google-chrome"
cp "$root/packaging/google-chrome/PKGBUILD" "$work/google-chrome/"
sed -i -e "s/^pkgver=.*/pkgver=${chrome_ver}/" -e "s/^sha256sums=.*/sha256sums=('${chrome_sha256}')/" "$work/google-chrome/PKGBUILD"
echo "==> Building google-chrome ($chrome_ver) native Arch package..."
(cd "$work/google-chrome" && makepkg --nodeps --noconfirm)

if [ "${NEODESK_BUILD_NVIDIA_580XX:-0}" = "1" ]; then
	if [ -z "${NVIDIA_580XX_AUR_COMMITS:-}" ]; then
		echo "build-repo: NEODESK_BUILD_NVIDIA_580XX=1 requires explicit pinned commits via NVIDIA_580XX_AUR_COMMITS='utils=<sha>,lib32=<sha>,settings=<sha>'" >&2
		exit 1
	fi
	echo "==> Building pinned NVIDIA 580xx legacy proprietary driver suite (Maxwell/Pascal/Volta — GTX 1080 Ti, etc.)..."
	for nv_aur in nvidia-580xx-utils lib32-nvidia-580xx-utils nvidia-580xx-settings; do
		key="${nv_aur##*-}"
		[ "$nv_aur" = "lib32-nvidia-580xx-utils" ] && key="lib32"
		nv_sha="$(printf '%s' "$NVIDIA_580XX_AUR_COMMITS" | tr ',' '\n' | awk -F= -v k="$key" '$1 == k { print $2; exit }')"
		if [[ ! "$nv_sha" =~ ^[0-9a-f]{40}$ ]]; then
			echo "build-repo: missing or invalid pinned 40-hex commit SHA for ${nv_aur} (key=${key})" >&2
			exit 1
		fi
		git clone "https://aur.archlinux.org/${nv_aur}.git" "$work/$nv_aur"
		git -C "$work/$nv_aur" checkout --detach "$nv_sha"
		if [ "$(git -C "$work/$nv_aur" rev-parse HEAD)" != "$nv_sha" ]; then
			echo "build-repo: ${nv_aur} commit mismatch (expected $nv_sha)" >&2
			exit 1
		fi
		if [ "$nv_aur" = "lib32-nvidia-580xx-utils" ]; then
			ln -sf "$work"/nvidia-580xx-utils/NVIDIA-Linux-x86_64-*.run "$work/$nv_aur/"
		fi
		(cd "$work/$nv_aur" && makepkg --nodeps --noconfirm)
	done
fi

mkdir -p "$out_dir"
cp "$work"/neodesk/neodesk-[0-9]*.pkg.tar.zst "$out_dir/"
cp "$work"/neodesk-live/neodesk-live-[0-9]*.pkg.tar.zst "$out_dir/"
cp "$work"/win11-icons/win11-icon-theme-neodesk-*.pkg.tar.zst "$out_dir/"
cp "$work"/powershell/powershell-neodesk-*.pkg.tar.zst "$out_dir/"
cp "$work"/plangothic/plangothic-fonts-neodesk-*.pkg.tar.zst "$out_dir/"
cp "$work"/ggml-rpc/ggml-rpc-neodesk-*.pkg.tar.zst "$out_dir/"
if [ -d "$work/neodesk-keyring" ]; then
	cp "$work"/neodesk-keyring/neodesk-keyring-*.pkg.tar.zst "$out_dir/"
fi
cp "$work"/ost-bin/ost-bin-*.pkg.tar.zst "$out_dir/"
cp "$work"/google-chrome/google-chrome-*.pkg.tar.zst "$out_dir/"
if [ -d "$work/wine-neodesk" ]; then
	cp "$work"/wine-neodesk/wine-neodesk-*.pkg.tar.zst "$out_dir/"
fi
if [ -d "$work/opencl-mesa-neodesk" ]; then
	cp "$work"/opencl-mesa-neodesk/opencl-mesa-neodesk-*.pkg.tar.zst "$out_dir/"
fi
if [ -d "$work/darling-neodesk" ]; then
	cp "$work"/darling-neodesk/darling-neodesk*.pkg.tar.zst "$out_dir/"
fi
if [ -d "$work/evdi-dkms" ]; then
	cp "$work"/evdi-dkms/evdi-dkms-[0-9]*.pkg.tar.zst "$out_dir/"
fi
if [ -d "$work/displaylink" ]; then
	cp "$work"/displaylink/displaylink-[0-9]*.pkg.tar.zst "$out_dir/"
fi
for nv_aur in nvidia-580xx-utils lib32-nvidia-580xx-utils nvidia-580xx-settings; do
	if [ -d "$work/$nv_aur" ]; then
		cp "$work/$nv_aur"/*.pkg.tar.zst "$out_dir/"
	fi
done

if [ "${NEODESK_SKIP_INDEX:-0}" = "1" ]; then
	echo "==> NEODESK_SKIP_INDEX=1: built unsigned packages ready in $out_dir (isolated signing runs next)."
	exit 0
fi

exec bash "$here/sign-and-index.sh" "$out_dir" "$out_dir"
