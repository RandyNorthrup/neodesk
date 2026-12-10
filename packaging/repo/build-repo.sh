#!/usr/bin/env bash
# Build the signed [neodesk] Arch Linux Pacman repository containing `neodesk`,
# `win11-icon-theme-neodesk`, and `ost-bin`, with SHA-512 checksums + optional
# GPG & NIST FIPS 204 ML-DSA-87 (OpenSSL 3.6+) post-quantum signatures.
#
# Usage: packaging/repo/build-repo.sh [OUTPUT_DIR]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
out_dir="${1:-$root/dist/repo}"

if [ "$(id -u)" -eq 0 ]; then
	echo "build-repo: run as a normal user (makepkg refuses root)" >&2
	exit 1
fi

work="$(mktemp -d -p "${TMPDIR:-/var/tmp}" neodesk-repo-XXXXXX)"
trap 'rm -rf "$work"' EXIT

version="$(sed -n 's/^pkgver=//p' "$root/packaging/arch/PKGBUILD")"

echo "==> Building neodesk ($version) Arch package..."
mkdir -p "$work/neodesk"
cp "$root/packaging/arch/PKGBUILD" "$root/packaging/arch/neodesk.install" "$work/neodesk/"
git -C "$root" archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk/neodesk-$version.tar.gz" HEAD
(
	cd "$work/neodesk"
	CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" makepkg --syncdeps --noconfirm
)

echo "==> Building win11-icon-theme-neodesk Arch package..."
mkdir -p "$work/win11-icons"
cp "$root/packaging/win11-icons/PKGBUILD" "$work/win11-icons/"
(cd "$work/win11-icons" && makepkg --syncdeps --noconfirm)

echo "==> Building ost-bin (Microsoft Teams native client) Arch package..."
mkdir -p "$work/ost-bin"
cp "$root/packaging/ost-bin/PKGBUILD" "$work/ost-bin/"
(cd "$work/ost-bin" && makepkg --syncdeps --noconfirm)

mkdir -p "$out_dir"
cp "$work"/neodesk/neodesk-[0-9]*.pkg.tar.zst "$out_dir/"
cp "$work"/win11-icons/win11-icon-theme-neodesk-*.pkg.tar.zst "$out_dir/"
cp "$work"/ost-bin/ost-bin-*.pkg.tar.zst "$out_dir/"

echo "==> Indexing [neodesk] Pacman repository database..."
repo_args=()
if [ -n "${NEODESK_GPG_KEY:-}" ]; then
	repo_args+=(--sign --key "$NEODESK_GPG_KEY")
fi
(
	cd "$out_dir"
	repo-add "${repo_args[@]}" neodesk.db.tar.zst ./*.pkg.tar.zst
	sha512sum ./*.pkg.tar.zst neodesk.db.tar.zst >SHA512SUMS
	# Optional NIST FIPS 204 ML-DSA-87 post-quantum detached signature (OpenSSL 3.5+/3.6+).
	if [ -n "${NEODESK_MLDSA_KEY:-}" ] && [ -f "$NEODESK_MLDSA_KEY" ]; then
		openssl pkeyutl -sign -inkey "$NEODESK_MLDSA_KEY" -rawin -in SHA512SUMS -out SHA512SUMS.mldsa87.sig
	fi
)

echo "Signed [neodesk] repository ready at $out_dir"
