#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Isolated signing and indexing script for the [neodesk] Arch Linux Pacman repository.
# Runs ZERO PKGBUILDs / third-party build code so signing keys are strictly isolated from makepkg (`C-1`).
#
# Enforces:
#   - Explicit channel routing via NEODESK_CHANNEL (`M-3`).
#   - Immutable package filename preservation: never overwrites already-published filenames (`M-4`).
#   - Mandatory GPG signature verification on BOTH `neodesk.db.tar.zst` AND `neodesk.files.tar.zst`
#     when merging upstream DBs, failing closed on any download, verify, or parse error (`M-5`).
#
# Usage: packaging/repo/sign-and-index.sh <PKG_DIR> [OUT_DIR]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
pkg_dir="${1:?usage: $0 <pkg_dir> [out_dir]}"
out_dir="${2:-$pkg_dir}"
channel="${NEODESK_CHANNEL:-stable}"
arch="${NEODESK_ARCH:-x86_64}"
upstream_base="${NEODESK_UPSTREAM_REPO_URL:-https://neodesk-updates.objectipy.workers.dev}/${channel}/${arch}"

mkdir -p "$out_dir"
pkg_dir="$(realpath "$pkg_dir")"
out_dir="$(realpath "$out_dir")"

if [ "${NEODESK_REQUIRE_SIGNING:-0}" = "1" ] && [ -z "${NEODESK_GPG_KEY:-}" ]; then
	echo "sign-and-index: NEODESK_REQUIRE_SIGNING=1 requires NEODESK_GPG_KEY" >&2
	exit 1
fi

if [ "$pkg_dir" != "$out_dir" ]; then
	shopt -s nullglob
	for pkg in "$pkg_dir"/*.pkg.tar.zst; do
		cp -f "$pkg" "$out_dir/"
	done
fi

work_verify="$(mktemp -d -p "${TMPDIR:-/tmp}" neodesk-verify-XXXXXX)"
trap 'rm -rf "$work_verify"' EXIT

existing_filenames=()
if [ "${NEODESK_MERGE_UPSTREAM_DB:-1}" = "1" ] && [ "${NEODESK_BOOTSTRAP_EMPTY_DB:-0}" != "1" ]; then
	echo "==> Fetching & verifying upstream [${channel}/${arch}] repository databases..."
	if ! curl -fsSL --retry 4 --retry-delay 3 --retry-all-errors "${upstream_base}/neodesk.db.tar.zst" -o "$work_verify/neodesk.db.tar.zst"; then
		echo "sign-and-index: failed to fetch upstream ${upstream_base}/neodesk.db.tar.zst (set NEODESK_BOOTSTRAP_EMPTY_DB=1 only for a brand-new empty channel)" >&2
		exit 1
	fi
	if ! curl -fsSL --retry 4 --retry-delay 3 --retry-all-errors "${upstream_base}/neodesk.files.tar.zst" -o "$work_verify/neodesk.files.tar.zst"; then
		echo "sign-and-index: failed to fetch upstream ${upstream_base}/neodesk.files.tar.zst" >&2
		exit 1
	fi

	# Verify BOTH upstream DB and files DB signatures strictly against our committed trusted keyring (`M-5`).
	if [ "${NEODESK_ALLOW_UNSIGNED_UPSTREAM_BOOTSTRAP:-0}" != "1" ]; then
		keyring_pub="$root/packaging/repo/neodesk-keyring/neodesk.gpg"
		if [ ! -f "$keyring_pub" ]; then
			echo "sign-and-index: missing trusted keyring $keyring_pub" >&2
			exit 1
		fi
		mkdir -p "$work_verify/gnupg"
		chmod 700 "$work_verify/gnupg"
		gpg --homedir "$work_verify/gnupg" --batch --import "$keyring_pub" >/dev/null 2>&1
		for db_name in neodesk.db.tar.zst neodesk.files.tar.zst; do
			if ! curl -fsSL --retry 4 --retry-delay 3 --retry-all-errors "${upstream_base}/${db_name}.sig" -o "$work_verify/${db_name}.sig"; then
				echo "sign-and-index: upstream ${db_name}.sig missing — refusing to merge unverified database" >&2
				exit 1
			fi
			if ! gpg --homedir "$work_verify/gnupg" --batch --verify "$work_verify/${db_name}.sig" "$work_verify/${db_name}"; then
				echo "sign-and-index: GPG verification of upstream ${db_name} FAILED — refusing to re-sign!" >&2
				exit 1
			fi
		done
	fi

	# Record every filename already published in the verified upstream DB (checked file, never fail-open process sub).
	python3 - "$work_verify/neodesk.db.tar.zst" >"$work_verify/existing-filenames.txt" <<'PY'
import io, subprocess, sys, tarfile
raw = subprocess.check_output(["zstd", "-dc", sys.argv[1]])
with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tf:
    for m in tf.getmembers():
        if m.name.endswith("/desc"):
            f = tf.extractfile(m)
            if f is None:
                continue
            text = f.read().decode("utf-8", errors="replace").splitlines()
            for idx, line in enumerate(text):
                if line.strip() == "%FILENAME%" and idx + 1 < len(text):
                    print(text[idx + 1].strip())
                    break
PY
	mapfile -t existing_filenames <"$work_verify/existing-filenames.txt"
	cp -f "$work_verify/neodesk.db.tar.zst" "$out_dir/neodesk.db.tar.zst"
	cp -f "$work_verify/neodesk.files.tar.zst" "$out_dir/neodesk.files.tar.zst"
	[ -f "$work_verify/neodesk.db.tar.zst.sig" ] && cp -f "$work_verify/neodesk.db.tar.zst.sig" "$out_dir/neodesk.db.tar.zst.sig"
	[ -f "$work_verify/neodesk.files.tar.zst.sig" ] && cp -f "$work_verify/neodesk.files.tar.zst.sig" "$out_dir/neodesk.files.tar.zst.sig"
fi

# Never overwrite an already-published immutable package filename (`M-4`).
new_pkgs=()
shopt -s nullglob
for pkg in "$out_dir"/*.pkg.tar.zst; do
	base="$(basename "$pkg")"
	already_published=0
	for existing in "${existing_filenames[@]}"; do
		if [ "$existing" = "$base" ]; then
			already_published=1
			break
		fi
	done
	if [ "$already_published" = "1" ] && [ "${NEODESK_FORCE_RESIGN_EXISTING:-0}" != "1" ]; then
		echo "==> Preserving immutable already-published package $base (skipping duplicate rebuild)"
		rm -f "$pkg" "${pkg}.sig"
		continue
	fi
	new_pkgs+=("$pkg")
done

if [ "${#new_pkgs[@]}" -eq 0 ] && [ ! -f "$out_dir/neodesk.db.tar.zst" ]; then
	echo "sign-and-index: no packages to index" >&2
	exit 1
fi

repo_args=(-R)
if [ -n "${NEODESK_GPG_KEY:-}" ]; then
	echo "==> Signing ${#new_pkgs[@]} new package(s) with GPG key ${NEODESK_GPG_KEY}..."
	for pkg in "${new_pkgs[@]}"; do
		gpg --batch --yes --detach-sign --no-armor -u "$NEODESK_GPG_KEY" -o "${pkg}.sig" "$pkg"
	done
	repo_args+=(--sign --key "$NEODESK_GPG_KEY")
fi

(
	cd "$out_dir"
	if [ "${#new_pkgs[@]}" -gt 0 ]; then
		rel_pkgs=()
		for pkg in "${new_pkgs[@]}"; do
			rel_pkgs+=("./$(basename "$pkg")")
		done
		repo-add "${repo_args[@]}" neodesk.db.tar.zst "${rel_pkgs[@]}"
	elif [ -n "${NEODESK_GPG_KEY:-}" ]; then
		# Ensure signed DBs and `.sig` files remain present even on a no-new-packages index refresh.
		[ -f neodesk.db.tar.zst.sig ] || gpg --batch --yes --detach-sign --no-armor -u "$NEODESK_GPG_KEY" -o neodesk.db.tar.zst.sig neodesk.db.tar.zst
		[ -f neodesk.files.tar.zst.sig ] || gpg --batch --yes --detach-sign --no-armor -u "$NEODESK_GPG_KEY" -o neodesk.files.tar.zst.sig neodesk.files.tar.zst
	fi
	# Replace symlinks (or create plain copies) so object storage serves neodesk.db & neodesk.files directly.
	for sym in neodesk.db neodesk.db.sig neodesk.files neodesk.files.sig; do
		if [ -L "$sym" ]; then
			target="$(readlink -f "$sym")"
			rm -f "$sym"
			cp "$target" "$sym"
		fi
	done
	[ -f neodesk.db ] || cp -f neodesk.db.tar.zst neodesk.db
	[ -f neodesk.files ] || cp -f neodesk.files.tar.zst neodesk.files
	[ -f neodesk.db.tar.zst.sig ] && [ ! -f neodesk.db.sig ] && cp -f neodesk.db.tar.zst.sig neodesk.db.sig
	[ -f neodesk.files.tar.zst.sig ] && [ ! -f neodesk.files.sig ] && cp -f neodesk.files.tar.zst.sig neodesk.files.sig

	# Hash the authoritative repository databases + any newly built package archives cleanly.
	shopt -s nullglob
	sum_targets=(neodesk.db.tar.zst neodesk.files.tar.zst ./*.pkg.tar.zst)
	sha512sum "${sum_targets[@]}" >SHA512SUMS
	if [ -n "${NEODESK_GPG_KEY:-}" ]; then
		gpg --batch --yes --armor --detach-sign -u "$NEODESK_GPG_KEY" -o SHA512SUMS.asc SHA512SUMS
	fi
	# Optional NIST FIPS 204 ML-DSA-87 post-quantum detached signature (OpenSSL 3.5+/3.6+).
	if [ -n "${NEODESK_MLDSA_KEY:-}" ] && [ -f "$NEODESK_MLDSA_KEY" ]; then
		openssl pkeyutl -sign -inkey "$NEODESK_MLDSA_KEY" -rawin -in SHA512SUMS -out SHA512SUMS.mldsa87.sig
	fi
	python3 "$here/generate-channel-json.py" "." "$channel" "$arch" >"channel.json"
)

if [ -n "${NEODESK_GPG_KEY:-}" ]; then
	echo "Signed [neodesk] repository (${channel}/${arch}) ready at $out_dir (GPG key: $NEODESK_GPG_KEY)"
else
	echo "Unsigned [neodesk] repository (${channel}/${arch}) ready at $out_dir (set NEODESK_GPG_KEY to sign)"
fi
