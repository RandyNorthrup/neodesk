#!/usr/bin/env bash
# Build the signed [neodesk] Arch Linux Pacman repository containing `neodesk`,
# `win11-icon-theme-neodesk`, `ost-bin`, and `xbox-cli`, with SHA-512 checksums
# + optional GPG & NIST FIPS 204 ML-DSA-87 (OpenSSL 3.6+) post-quantum signatures.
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

echo "==> Resolving latest RandyNorthrup/ost release for ost-bin..."
ost_tag="$(curl -fsSL https://api.github.com/repos/RandyNorthrup/ost/releases/latest | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
if [[ ! "$ost_tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-.][A-Za-z0-9.]+)?$ ]]; then
	echo "build-repo: unexpected RandyNorthrup/ost release tag: '$ost_tag'" >&2
	exit 1
fi
ost_ver="${ost_tag#v}"
ost_asset="OST-${ost_ver}-x86_64.AppImage"
ost_base="https://github.com/RandyNorthrup/ost/releases/download/${ost_tag}"
mkdir -p "$work/ost-bin"
curl -fsSL "https://raw.githubusercontent.com/RandyNorthrup/ost/${ost_tag}/desktop/packaging/aur/ost-bin/PKGBUILD" -o "$work/ost-bin/PKGBUILD"
ost_sha256="$(curl -fsSL "${ost_base}/SHA256SUMS" | awk -v asset="$ost_asset" '$2 == asset { print $1; exit }')"
if [[ ! "$ost_sha256" =~ ^[0-9a-f]{64}$ ]]; then
	echo "build-repo: missing or invalid SHA-256 for $ost_asset in RandyNorthrup/ost $ost_tag SHA256SUMS" >&2
	exit 1
fi
sed -i -e "s/^pkgver=.*/pkgver=${ost_ver}/" -e "s/^sha256sums_x86_64=.*/sha256sums_x86_64=('${ost_sha256}')/" "$work/ost-bin/PKGBUILD"
echo "==> Building ost-bin ($ost_ver) Arch package from upstream RandyNorthrup/ost..."
(cd "$work/ost-bin" && makepkg --syncdeps --noconfirm)

echo "==> Resolving latest xbox/cli release for xbox-cli..."
xbox_meta="$(curl -fsSL https://api.github.com/repos/xbox/cli/releases/latest | python3 -c '
import json, sys
rel = json.load(sys.stdin)
tag = rel.get("tag_name", "")
digest = ""
for asset in rel.get("assets", []):
    if asset.get("name") == "xbox-linux-x64.zip":
        digest = asset.get("digest", "")
        break
print(tag)
print(digest.removeprefix("sha256:"))
')"
xbox_tag="$(printf '%s\n' "$xbox_meta" | sed -n '1p')"
xbox_sha256="$(printf '%s\n' "$xbox_meta" | sed -n '2p')"
if [[ ! "$xbox_tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-.][A-Za-z0-9.]+)?$ ]]; then
	echo "build-repo: unexpected xbox/cli release tag: '$xbox_tag'" >&2
	exit 1
fi
if [[ ! "$xbox_sha256" =~ ^[0-9a-f]{64}$ ]]; then
	echo "build-repo: missing or invalid SHA-256 digest for xbox-linux-x64.zip in xbox/cli $xbox_tag" >&2
	exit 1
fi
xbox_ver="${xbox_tag#v}"
mkdir -p "$work/xbox-cli"
cat >"$work/xbox-cli/PKGBUILD" <<EOF
pkgname=xbox-cli
pkgver=${xbox_ver}
pkgrel=1
pkgdesc='Official Xbox CLI: build, release, and operate Xbox games from your terminal, scripts, and AI agents'
arch=('x86_64')
url='https://github.com/xbox/cli'
license=('MIT')
depends=('glibc' 'zlib' 'openssl')
options=('!strip' '!debug')
source_x86_64=("xbox-cli-\${pkgver}-linux-x64.zip::https://github.com/xbox/cli/releases/download/${xbox_tag}/xbox-linux-x64.zip")
sha256sums_x86_64=('${xbox_sha256}')

package() {
	install -Dm755 xbox "\$pkgdir/usr/bin/xbox"
	install -Dm644 LICENSE "\$pkgdir/usr/share/licenses/\$pkgname/LICENSE"
	install -Dm644 NOTICE.md "\$pkgdir/usr/share/licenses/\$pkgname/NOTICE.md"
}
EOF
echo "==> Building xbox-cli ($xbox_ver) Arch package from upstream xbox/cli..."
(cd "$work/xbox-cli" && makepkg --syncdeps --noconfirm)

mkdir -p "$out_dir"
cp "$work"/neodesk/neodesk-[0-9]*.pkg.tar.zst "$out_dir/"
cp "$work"/win11-icons/win11-icon-theme-neodesk-*.pkg.tar.zst "$out_dir/"
cp "$work"/ost-bin/ost-bin-*.pkg.tar.zst "$out_dir/"
cp "$work"/xbox-cli/xbox-cli-*.pkg.tar.zst "$out_dir/"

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
