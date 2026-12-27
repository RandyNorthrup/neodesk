#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Sign and atomically publish NeoDesk OS Live ISOs (Direct Online + Full Offline) to:
#   1. Cloudflare R2 bucket `neodesk-os-releases` under BOTH immutable versioned paths
#      (`releases/v<ver>/...`) AND canonical always-available `releases/latest/...` paths.
#   2. GitHub Release `v<ver>` (Online ISO < 2.0 GiB + signed ISO-SHA512SUMS).
#
# Enforces:
#   - Fail-closed signing when NEODESK_REQUIRE_SIGNING=1 (default: 1 for R2 latest/ updates)
#     so unsigned checksums can never overwrite previously signed .asc/.mldsa87.sig files.
#   - Immutable versioned ISO protection (refuses to overwrite an already-published versioned ISO
#     unless NEODESK_FORCE_OVERWRITE_ISO=1).
#   - Same-version flavor merging in latest.json and SHA512SUMS so publishing `online` then `full`
#     (or vice versa) for the same release keeps both images indexed.
#
# Usage:
#   NEODESK_GPG_KEY=<FPR> NEODESK_MLDSA_KEY=<PEM> \
#     packaging/iso/publish-iso.sh <VERSION> <ISO_DIR>
set -euo pipefail

ver="${1:?usage: $0 <version-without-v> <iso_dir>}"
iso_dir="${2:?usage: $0 <version-without-v> <iso_dir>}"
tag="v${ver}"
bucket="${NEODESK_ISO_R2_BUCKET:-neodesk-os-releases}"
public_base="${NEODESK_ISO_PUBLIC_BASE:-https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev}"
repo="${NEODESK_GITHUB_REPO:-RandyNorthrup/neodesk}"
skip_gh="${NEODESK_SKIP_GH_UPLOAD:-0}"
skip_r2="${NEODESK_SKIP_R2_UPLOAD:-0}"
require_signing="${NEODESK_REQUIRE_SIGNING:-1}"
force_overwrite="${NEODESK_FORCE_OVERWRITE_ISO:-0}"

if [ "$require_signing" = "1" ] && [ -z "${NEODESK_GPG_KEY:-}" ]; then
	echo "publish-iso: NEODESK_REQUIRE_SIGNING=1 requires NEODESK_GPG_KEY (refusing to publish unsigned checksums)" >&2
	exit 1
fi

iso_dir="$(realpath "$iso_dir")"
online_iso="$iso_dir/neodesk-os-online-${ver}-x86_64.iso"
full_iso="$iso_dir/neodesk-os-${ver}-x86_64.iso"

isos=()
[ -f "$online_iso" ] && isos+=("$online_iso")
[ -f "$full_iso" ] && isos+=("$full_iso")
if [ "${#isos[@]}" -eq 0 ]; then
	echo "publish-iso: no v${ver} ISO found in $iso_dir (expected neodesk-os-online-${ver}-x86_64.iso and/or neodesk-os-${ver}-x86_64.iso)" >&2
	exit 1
fi

# Fetch existing latest.json (best-effort) so publishing one flavor for the same release version
# preserves the sibling flavor in latest.json and SHA512SUMS instead of dropping it.
existing_latest_json="$iso_dir/.existing-latest.json"
rm -f "$existing_latest_json"
if [ "$skip_r2" != "1" ]; then
	curl -fsSL --max-time 15 "${public_base}/releases/latest/latest.json" -o "$existing_latest_json" 2>/dev/null || rm -f "$existing_latest_json"
fi

echo "==> Computing SHA-512 checksums and manifest for v${ver}..."
python3 - "$ver" "$iso_dir" "$public_base" "$existing_latest_json" <<'PY'
import datetime, hashlib, json, os, sys

ver, iso_dir, base, existing_path = sys.argv[1:5]
now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
images = {}

if os.path.isfile(existing_path):
    try:
        prev = json.load(open(existing_path, encoding="utf-8"))
        if prev.get("version") == ver and isinstance(prev.get("images"), dict):
            images.update(prev["images"])
    except Exception:
        pass

def digest(path):
    h = hashlib.sha512()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

for kind, ver_name, latest_name in [
    ("online", f"neodesk-os-online-{ver}-x86_64.iso", "neodesk-os-online-x86_64.iso"),
    ("full", f"neodesk-os-{ver}-x86_64.iso", "neodesk-os-x86_64.iso"),
]:
    path = os.path.join(iso_dir, ver_name)
    if not os.path.isfile(path):
        continue
    sha = digest(path)
    size = os.path.getsize(path)
    images[kind] = {
        "filename": ver_name,
        "latest_filename": latest_name,
        "bytes": size,
        "sha512": sha,
        "url": f"{base}/releases/v{ver}/{ver_name}",
        "latest_url": f"{base}/releases/latest/{latest_name}",
    }

meta = {"version": ver, "tag": f"v{ver}", "published_at": now, "images": images}
with open(os.path.join(iso_dir, "latest.json"), "w", encoding="utf-8") as f:
    json.dump(meta, f, indent=2)
    f.write("\n")

ver_sums = []
latest_sums = []
for kind in ("online", "full"):
    info = images.get(kind)
    if not info:
        continue
    ver_sums.append(f"{info['sha512']}  {info['filename']}")
    latest_sums.append(f"{info['sha512']}  {info['latest_filename']}")

with open(os.path.join(iso_dir, "SHA512SUMS"), "w", encoding="utf-8") as f:
    f.write("\n".join(ver_sums) + "\n")
with open(os.path.join(iso_dir, "ISO-SHA512SUMS"), "w", encoding="utf-8") as f:
    f.write("\n".join(ver_sums) + "\n")
with open(os.path.join(iso_dir, "LATEST-SHA512SUMS"), "w", encoding="utf-8") as f:
    f.write("\n".join(latest_sums) + "\n")
PY
rm -f "$existing_latest_json"

if [ -n "${NEODESK_GPG_KEY:-}" ]; then
	for sumfile in SHA512SUMS ISO-SHA512SUMS LATEST-SHA512SUMS; do
		gpg --batch --yes --armor --detach-sign -u "$NEODESK_GPG_KEY" -o "$iso_dir/${sumfile}.asc" "$iso_dir/${sumfile}"
	done
fi
if [ -n "${NEODESK_MLDSA_KEY:-}" ] && [ -f "$NEODESK_MLDSA_KEY" ]; then
	for sumfile in SHA512SUMS ISO-SHA512SUMS LATEST-SHA512SUMS; do
		openssl pkeyutl -sign -inkey "$NEODESK_MLDSA_KEY" -rawin -in "$iso_dir/${sumfile}" -out "$iso_dir/${sumfile}.mldsa87.sig"
	done
fi

r2_upload_small() {
	local src="$1"
	local key="$2"
	local cc="$3"
	local ct="${4:-application/octet-stream}"
	if command -v aws >/dev/null 2>&1 && [ -n "${CLOUDFLARE_ACCOUNT_ID:-}" ] && [ -n "${R2_ACCESS_KEY_ID:-}" ] && [ -n "${R2_SECRET_ACCESS_KEY:-}" ]; then
		AWS_ACCESS_KEY_ID="$R2_ACCESS_KEY_ID" \
			AWS_SECRET_ACCESS_KEY="$R2_SECRET_ACCESS_KEY" \
			AWS_DEFAULT_REGION="auto" \
			aws s3 cp "$src" "s3://${bucket}/${key}" \
			--endpoint-url "https://${CLOUDFLARE_ACCOUNT_ID}.r2.cloudflarestorage.com" \
			--cache-control "$cc" \
			--content-type "$ct" \
			--only-show-errors
	else
		WRANGLER_HIDE_BANNER=true npx --yes wrangler r2 object put "${bucket}/${key}" \
			--remote --file "$src" --cache-control "$cc" --content-type "$ct"
	fi
}

check_immutable_absent() {
	local key="$1"
	if [ "$force_overwrite" = "1" ]; then
		return 0
	fi
	local code
	code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 15 -I "${public_base}/${key}" || true)"
	if [ "$code" = "200" ]; then
		echo "publish-iso: immutable ISO ${key} already exists on R2 — refusing to overwrite (bump version or pass NEODESK_FORCE_OVERWRITE_ISO=1)" >&2
		exit 1
	fi
}

if [ "$skip_r2" != "1" ]; then
	echo "==> Uploading versioned + canonical latest ISOs to Cloudflare R2 bucket '${bucket}'..."
	IMMUTABLE_CC="public, max-age=31536000, immutable"
	MUTABLE_CC="public, max-age=300, s-maxage=300"

	if [ -f "$online_iso" ]; then
		vkey="releases/${tag}/neodesk-os-online-${ver}-x86_64.iso"
		lkey="releases/latest/neodesk-os-online-x86_64.iso"
		check_immutable_absent "$vkey"
		if command -v aws >/dev/null 2>&1 && [ -n "${CLOUDFLARE_ACCOUNT_ID:-}" ] && [ -n "${R2_ACCESS_KEY_ID:-}" ] && [ -n "${R2_SECRET_ACCESS_KEY:-}" ]; then
			r2_upload_small "$online_iso" "$vkey" "$IMMUTABLE_CC" "application/x-iso9660-image"
			r2_upload_small "$online_iso" "$lkey" "$MUTABLE_CC" "application/x-iso9660-image"
		else
			python3 "$(dirname "$0")/r2-multipart-upload.py" --bucket "$bucket" \
				--put "${online_iso}:${vkey}:application/x-iso9660-image:${IMMUTABLE_CC}" \
				--copy "${vkey}:${lkey}:application/x-iso9660-image:${MUTABLE_CC}"
		fi
	fi
	if [ -f "$full_iso" ]; then
		vkey="releases/${tag}/neodesk-os-${ver}-x86_64.iso"
		lkey="releases/latest/neodesk-os-x86_64.iso"
		check_immutable_absent "$vkey"
		if command -v aws >/dev/null 2>&1 && [ -n "${CLOUDFLARE_ACCOUNT_ID:-}" ] && [ -n "${R2_ACCESS_KEY_ID:-}" ] && [ -n "${R2_SECRET_ACCESS_KEY:-}" ]; then
			r2_upload_small "$full_iso" "$vkey" "$IMMUTABLE_CC" "application/x-iso9660-image"
			r2_upload_small "$full_iso" "$lkey" "$MUTABLE_CC" "application/x-iso9660-image"
		else
			python3 "$(dirname "$0")/r2-multipart-upload.py" --bucket "$bucket" \
				--put "${full_iso}:${vkey}:application/x-iso9660-image:${IMMUTABLE_CC}" \
				--copy "${vkey}:${lkey}:application/x-iso9660-image:${MUTABLE_CC}"
		fi
	fi

	# Flip checksums, signatures, and latest.json LAST (atomic metadata flip).
	r2_upload_small "$iso_dir/SHA512SUMS" "releases/${tag}/SHA512SUMS" "$MUTABLE_CC" "text/plain; charset=utf-8"
	[ -f "$iso_dir/SHA512SUMS.asc" ] && r2_upload_small "$iso_dir/SHA512SUMS.asc" "releases/${tag}/SHA512SUMS.asc" "$MUTABLE_CC" "text/plain; charset=utf-8"
	[ -f "$iso_dir/SHA512SUMS.mldsa87.sig" ] && r2_upload_small "$iso_dir/SHA512SUMS.mldsa87.sig" "releases/${tag}/SHA512SUMS.mldsa87.sig" "$MUTABLE_CC" "application/octet-stream"

	r2_upload_small "$iso_dir/LATEST-SHA512SUMS" "releases/latest/SHA512SUMS" "$MUTABLE_CC" "text/plain; charset=utf-8"
	[ -f "$iso_dir/LATEST-SHA512SUMS.asc" ] && r2_upload_small "$iso_dir/LATEST-SHA512SUMS.asc" "releases/latest/SHA512SUMS.asc" "$MUTABLE_CC" "text/plain; charset=utf-8"
	[ -f "$iso_dir/LATEST-SHA512SUMS.mldsa87.sig" ] && r2_upload_small "$iso_dir/LATEST-SHA512SUMS.mldsa87.sig" "releases/latest/SHA512SUMS.mldsa87.sig" "$MUTABLE_CC" "application/octet-stream"
	r2_upload_small "$iso_dir/latest.json" "releases/latest/latest.json" "$MUTABLE_CC" "application/json"
fi

if [ "$skip_gh" != "1" ] && [ -f "$online_iso" ]; then
	echo "==> Uploading Online Live ISO + signed checksums to GitHub Release ${tag}..."
	gh_assets=("$online_iso" "$iso_dir/ISO-SHA512SUMS")
	[ -f "$iso_dir/ISO-SHA512SUMS.asc" ] && gh_assets+=("$iso_dir/ISO-SHA512SUMS.asc")
	[ -f "$iso_dir/ISO-SHA512SUMS.mldsa87.sig" ] && gh_assets+=("$iso_dir/ISO-SHA512SUMS.mldsa87.sig")
	gh release upload "$tag" --repo "$repo" --clobber "${gh_assets[@]}"
fi

echo "==> NeoDesk OS ${tag} ISO publication complete."
