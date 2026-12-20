#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Build and install the Windows 11 icon theme File Explorer draws files with (this folder's PKGBUILD, not in Arch's
# repositories), as the owner installs it, in CI's container (run as root; makepkg itself refuses root, so an
# unprivileged "builder" builds it).
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
useradd --create-home builder
install -o builder -m 644 "$here/PKGBUILD" /home/builder/PKGBUILD
runuser -u builder -- bash -euo pipefail -c 'cd ~ && makepkg --noconfirm'
pacman -U --noconfirm /home/builder/win11-icon-theme-neodesk-*.pkg.tar.zst
