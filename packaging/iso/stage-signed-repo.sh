#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Stage and cryptographically verify the signed [neodesk] binary packages needed by
# packaging/iso/build-iso.sh (flavor: online or full) from the Cloudflare R2 CDN.
#
# Usage: packaging/iso/stage-signed-repo.sh <online|full> <DEST_DIR>
set -euo pipefail

flavor="${1:?usage: $0 <online|full> <dest_dir>}"
dest="${2:?usage: $0 <online|full> <dest_dir>}"
expect_ver="${NEODESK_EXPECT_VERSION:-}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
channel="${NEODESK_CHANNEL:-stable}"
arch="${NEODESK_ARCH:-x86_64}"
upstream="${NEODESK_UPSTREAM_REPO_URL:-https://neodesk-updates.objectipy.workers.dev}/${channel}/${arch}"
keyring="$root/packaging/repo/neodesk-keyring/neodesk.gpg"

if [[ "$flavor" != "online" && "$flavor" != "full" ]]; then
	echo "stage-signed-repo: unsupported flavor '$flavor' (expected 'online' or 'full')" >&2
	exit 1
fi
if [ ! -f "$keyring" ]; then
	echo "stage-signed-repo: missing committed keyring $keyring" >&2
	exit 1
fi

mkdir -p "$dest"
dest="$(realpath "$dest")"
verify_gpg="$(mktemp -d -p "${TMPDIR:-/tmp}" neodesk-iso-gpg-XXXXXX)"
trap 'rm -rf "$verify_gpg"' EXIT
chmod 700 "$verify_gpg"
gpg --homedir "$verify_gpg" --batch --import "$keyring" >/dev/null 2>&1

echo "==> Fetching & GPG-verifying [${channel}/${arch}] repository metadata..."
for meta in \
	neodesk.db neodesk.db.sig neodesk.db.tar.zst neodesk.db.tar.zst.sig \
	neodesk.files neodesk.files.sig neodesk.files.tar.zst neodesk.files.tar.zst.sig; do
	curl -fsSL --retry 4 --retry-delay 2 --retry-all-errors "${upstream}/${meta}" -o "${dest}/${meta}"
done

gpg --homedir "$verify_gpg" --batch --verify "${dest}/neodesk.db.tar.zst.sig" "${dest}/neodesk.db.tar.zst" >/dev/null 2>&1
gpg --homedir "$verify_gpg" --batch --verify "${dest}/neodesk.files.tar.zst.sig" "${dest}/neodesk.files.tar.zst" >/dev/null 2>&1

pkg_list="$verify_gpg/pkgs.txt"
python3 - "${dest}/neodesk.db.tar.zst" "$flavor" "$expect_ver" >"$pkg_list" <<'PY'
import io, subprocess, sys, tarfile

db_path, flavor, expect_ver = sys.argv[1:4]
want = {
    "neodesk",
    "neodesk-live",
    "neodesk-keyring",
    "win11-icon-theme-neodesk",
    "powershell-neodesk",
    "plangothic-fonts-neodesk",
    "app-fonts-neodesk",
}
if flavor == "full":
    want.update({
        "evdi-dkms",
        "displaylink",
        "ggml-rpc-neodesk",
        "opencl-mesa-neodesk",
        "wine-neodesk",
    })

# Arch packages that NeoDesk builds itself: build-iso.sh takes them when they are newer than Arch's.
own_builds = {"gtk4"}

raw = subprocess.check_output(["zstd", "-dc", db_path])
found = {}
versions = {}
with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tf:
    for m in tf.getmembers():
        if not m.name.endswith("/desc"):
            continue
        f = tf.extractfile(m)
        if f is None:
            continue
        d, key = {}, None
        for line in f.read().decode("utf-8", errors="replace").splitlines():
            line = line.strip()
            if line.startswith("%") and line.endswith("%"):
                key = line[1:-1]
                d[key] = []
            elif key and line:
                d[key].append(line)
        name = (d.get("NAME") or [""])[0]
        fn = (d.get("FILENAME") or [""])[0]
        ver = (d.get("VERSION") or [""])[0]
        if (name in want or name in own_builds) and fn:
            found[name] = fn
            versions[name] = ver

missing = sorted(want - set(found))
if missing:
    sys.exit(f"stage-signed-repo: missing required packages in upstream DB: {', '.join(missing)}")
if expect_ver:
    for core_pkg in ("neodesk", "neodesk-live"):
        got = versions.get(core_pkg, "")
        if not (got == expect_ver or got.startswith(f"{expect_ver}-")):
            sys.exit(
                f"stage-signed-repo: upstream CDN has {core_pkg}={got!r}, expected version {expect_ver!r} "
                f"(publish signed {expect_ver} packages to [neodesk] before building the ISO)"
            )
for name in sorted(found):
    print(found[name])
PY

while IFS= read -r fn; do
	[ -n "$fn" ] || continue
	echo "  -> Fetching & verifying $fn"
	if [ ! -f "${dest}/${fn}" ]; then
		curl -fsSL --retry 4 --retry-delay 2 --retry-all-errors "${upstream}/${fn}" -o "${dest}/${fn}"
	fi
	curl -fsSL --retry 4 --retry-delay 2 --retry-all-errors "${upstream}/${fn}.sig" -o "${dest}/${fn}.sig"
	gpg --homedir "$verify_gpg" --batch --verify "${dest}/${fn}.sig" "${dest}/${fn}" >/dev/null 2>&1
done <"$pkg_list"

echo "==> Staged and GPG-verified ${flavor} ISO repository at ${dest}."
