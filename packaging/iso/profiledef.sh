#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# NeoDesk OS archiso-92 profile definition (zero GRUB, silent UEFI + Legacy BIOS).
# shellcheck disable=SC2034
iso_name="neodesk-os"
iso_label="NEODESK_OS"
iso_publisher="NeoDesk OS <https://github.com/RandyNorthrup/neodesk>"
iso_application="NeoDesk OS Live & Turnkey Installer"
iso_version="0.2.11"
install_dir="arch"
buildmodes=('iso')
bootmodes=('bios.syslinux' 'uefi.systemd-boot')
arch="x86_64"
pacman_conf="pacman.conf"
airootfs_image_type="squashfs"
airootfs_image_tool_options=('-comp' 'zstd' '-Xcompression-level' '15' '-b' '1M')
file_permissions=(
	["/etc/shadow"]="0:0:400"
	["/etc/gshadow"]="0:0:400"
	["/root"]="0:0:750"
	["/etc/sudoers.d/10-neodesk-live"]="0:0:440"
	["/usr/local/bin/neodesk-live-session"]="0:0:755"
	["/usr/local/bin/neodesk-pxe-monitor"]="0:0:755"
)
