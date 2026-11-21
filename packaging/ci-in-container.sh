#!/usr/bin/env bash
# Run CI's quality job here on the current commit: its pinned image, its environment and its own steps, in order.
# The steps are read from .github/workflows/ci.yml and run as written (each with the shell it names); the checkout
# step is the current commit. Give step names to stop after the last one, e.g. "Quality gates".
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
image=$(sed -n 's/^ *image: *//p' "$root/.github/workflows/ci.yml" | head -n1)
options=$(sed -n 's/^ *options: *//p' "$root/.github/workflows/ci.yml" | head -n1)  # the container's own options
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$root" archive --format=tar --prefix=checkout/ -o "$work/checkout.tar" HEAD
cp "$root/.github/workflows/ci.yml" "$work/"
cp "$root/packaging/run_workflow_job.py" "$work/"

# shellcheck disable=SC2086 # the options are words, as the runner passes them to docker create
docker run --rm $options -v "$work:/build:ro" "$image" bash -euo pipefail -c '
	pacman -Syu --noconfirm --needed python python-yaml >/dev/null  # a full upgrade: Arch has no partial ones
	python /build/run_workflow_job.py /build/ci.yml quality /build/checkout.tar "$@"
' bash "$@"
