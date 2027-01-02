#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Make CI's container ready for the gates, after its packages are installed and the checkout is in place (every
# container job of .github/workflows/ci.yml runs this as root, in the checkout).
set -euo pipefail

workspace=${GITHUB_WORKSPACE:?the checkout}

# Sway's binary asks for CAP_SYS_NICE, which Docker's default set lacks, so exec fails; nothing here needs realtime
# scheduling.
setcap -r /usr/bin/sway

# The locale Settings' test scenery runs in (tests/ui/settings_scenery.py: the owner's, a 12-hour clock); the image
# has only C.
sed -i 's/^#\(en_US.UTF-8 UTF-8\)/\1/' /etc/locale.gen
locale-gen >/dev/null

# PowerShell runs the install scripts of Chocolatey packages, and isn't in Arch's repositories: the one NeoDesk packages.
# shellcheck disable=SC1091,SC2154 # the PKGBUILD, which says where it is and what its checksum is
(
	. "$workspace/packaging/powershell/PKGBUILD"
	archive=$(mktemp)
	curl -fsSL --retry 5 --retry-all-errors -o "$archive" "${source[0]#*::}"
	echo "${sha256sums[0]}  $archive" | sha256sum --check --quiet
	mkdir -p /opt/microsoft/powershell/7
	tar -xzf "$archive" -C /opt/microsoft/powershell/7
	rm "$archive"
	chmod 755 /opt/microsoft/powershell/7/pwsh
	ln -s /opt/microsoft/powershell/7/pwsh /usr/bin/pwsh
)

# The gates run unprivileged: as root, the tests of unreadable and unwritable files could not fail, and the desktop
# never runs as root.
useradd --create-home tester
chown -R tester "$workspace"

# The environment from the lockfile; PyGObject, pycairo and dbus-python come from the distribution, as at runtime.
# shellcheck disable=SC2016 # expanded by the inner shell, from its argument
runuser -u tester -- env HOME=/home/tester bash -euo pipefail -c '
	git config --global --add safe.directory "$1"
	cd "$1"
	uv venv --system-site-packages .venv
	uv sync --locked --no-install-package pygobject --no-install-package pycairo --no-install-package dbus-python
' bash "$workspace"
