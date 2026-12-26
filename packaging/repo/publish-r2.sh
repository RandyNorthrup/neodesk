#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Atomic Cloudflare R2 publisher for the signed NeoDesk OS [neodesk] pacman repository.
# Uploads immutable package archives FIRST, then atomically flips mutable repo DBs & channel.json
# LAST so pacman clients never observe a half-uploaded index.
#
# Required env vars:
#   CLOUDFLARE_ACCOUNT_ID   Cloudflare account ID
#   R2_ACCESS_KEY_ID        R2 S3-compatible API access key (Object Read & Write on neodesk-updates)
#   R2_SECRET_ACCESS_KEY    R2 S3-compatible API secret key
# Optional env vars:
#   R2_BUCKET               Bucket name (default: neodesk-updates)
#   NEODESK_ARCH            Target architecture (default: x86_64)
#   NEODESK_CHANNEL         Release channel prefix (default: stable)
set -euo pipefail

repo_dir="${1:?usage: $0 <repo_dir>}"
bucket="${R2_BUCKET:-neodesk-updates}"
arch="${NEODESK_ARCH:-x86_64}"
channel="${NEODESK_CHANNEL:-stable}"

: "${CLOUDFLARE_ACCOUNT_ID:?set CLOUDFLARE_ACCOUNT_ID}"
: "${R2_ACCESS_KEY_ID:?set R2_ACCESS_KEY_ID}"
: "${R2_SECRET_ACCESS_KEY:?set R2_SECRET_ACCESS_KEY}"

endpoint="https://${CLOUDFLARE_ACCOUNT_ID}.r2.cloudflarestorage.com"
export AWS_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID"
export AWS_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY"
export AWS_DEFAULT_REGION="auto"

if ! command -v aws >/dev/null 2>&1; then
	echo "error: awscli (aws) is required to publish to Cloudflare R2 S3 API" >&2
	exit 1
fi

if [ ! -f "$repo_dir/neodesk.db.tar.zst" ]; then
	echo "error: $repo_dir/neodesk.db.tar.zst not found (run build-repo.sh first)" >&2
	exit 1
fi

if [ "${NEODESK_REQUIRE_SIGNING:-0}" = "1" ] && [ ! -f "$repo_dir/neodesk.db.tar.zst.sig" ]; then
	echo "error: NEODESK_REQUIRE_SIGNING=1 but $repo_dir/neodesk.db.tar.zst.sig is missing" >&2
	exit 1
fi

prefix="s3://${bucket}/${channel}/${arch}"

echo "==> Generating channel.json metadata..."
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
python3 "$script_dir/generate-channel-json.py" "$repo_dir" "$channel" "$arch" >"$repo_dir/channel.json"

echo "==> Step 1/2: Checking immutability & uploading new package archives + signatures to ${prefix}/ ..."
shopt -s nullglob
for pkg in "$repo_dir"/*.pkg.tar.zst; do
	base="$(basename "$pkg")"
	# Never overwrite an already-published immutable package archive OR desync its `.sig` on retry (`M-4`).
	if aws s3api head-object \
		--bucket "$bucket" \
		--key "${channel}/${arch}/${base}" \
		--endpoint-url "$endpoint" >/dev/null 2>&1; then
		if [ "${NEODESK_FORCE_RESIGN_EXISTING:-0}" != "1" ]; then
			echo "error: immutable archive ${channel}/${arch}/${base} already exists in R2 — refusing to overwrite archive or desync its .sig/DB!" >&2
			echo "       bump pkgver/pkgrel, or re-run sign-and-index against the live DB so duplicate builds are skipped." >&2
			exit 1
		fi
		# When bootstrapping signatures for existing immutable archives, upload ONLY the missing `.sig`, never overwrite `.pkg.tar.zst`.
		if [ -f "${pkg}.sig" ]; then
			aws s3 cp "${pkg}.sig" "${prefix}/${base}.sig" \
				--endpoint-url "$endpoint" \
				--cache-control "public, max-age=31536000, immutable" \
				--only-show-errors
		fi
		continue
	fi
	aws s3 cp "$pkg" "${prefix}/${base}" \
		--endpoint-url "$endpoint" \
		--cache-control "public, max-age=31536000, immutable" \
		--only-show-errors
	if [ -f "${pkg}.sig" ]; then
		aws s3 cp "${pkg}.sig" "${prefix}/${base}.sig" \
			--endpoint-url "$endpoint" \
			--cache-control "public, max-age=31536000, immutable" \
			--only-show-errors
	fi
done

echo "==> Step 2/2: Atomically publishing repo databases, checksums, and channel.json..."
for name in \
	neodesk.db.tar.zst neodesk.db.tar.zst.sig neodesk.db neodesk.db.sig \
	neodesk.files.tar.zst neodesk.files.tar.zst.sig neodesk.files neodesk.files.sig \
	SHA512SUMS SHA512SUMS.asc SHA512SUMS.mldsa87.sig channel.json; do
	if [ -e "$repo_dir/$name" ]; then
		aws s3 cp --follow-symlinks "$repo_dir/$name" "${prefix}/${name}" \
			--endpoint-url "$endpoint" \
			--cache-control "public, max-age=60, s-maxage=60" \
			--only-show-errors
	fi
done

if [ -f "$repo_dir/neodesk.db.tar.zst.sig" ]; then
	echo "==> Published signed [neodesk] repo (${channel}/${arch}) to Cloudflare R2 bucket '${bucket}'."
else
	echo "==> Published unsigned [neodesk] repo (${channel}/${arch}) to Cloudflare R2 bucket '${bucket}'."
fi
