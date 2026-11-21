#!/usr/bin/env bash
# Run CI's quality job here, in the same pinned Arch image with the same packages and steps, on the current commit.
# The image and the package list are read from .github/workflows/ci.yml, so the two cannot drift apart.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
workflow="$root/.github/workflows/ci.yml"
image=$(sed -n 's/^ *image: *//p' "$workflow" | head -n1)
# The "Install system dependencies" step: a folded block of pacman arguments.
packages=$(awk '/name: Install system dependencies/ {found=1; next}
	found && /run: >-/ {block=1; next}
	block && /^ *- / {exit}
	block {sub(/^ */, ""); printf "%s ", $0}' "$workflow" | sed 's/^pacman -Syu --noconfirm --needed //')
step=${1:-quality} # a justfile recipe: quality (the default), test-red, test-ui...
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
git -C "$root" archive --format=tar --prefix=neodesk/ -o "$work/neodesk.tar" HEAD

docker run --rm -v "$work:/build:ro" -e PYGOBJECT_STUB_CONFIG=Gtk4,Gdk4 "$image" bash -euo pipefail -c "
	pacman -Syu --noconfirm --needed $packages >/dev/null
	tar -xf /build/neodesk.tar -C /tmp
	cd /tmp/neodesk
	git init -q && git add -A && git -c user.name=ci -c user.email=ci@localhost commit -qm ci
	uv venv -q --system-site-packages .venv
	uv sync -q --locked --no-install-package pygobject --no-install-package pycairo --no-install-package dbus-python
	just $step
"
