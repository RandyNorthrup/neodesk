#!/usr/bin/env bash
# NeoDesk OS archiso profile definition.
# shellcheck disable=SC2034
iso_name="neodesk-os"
iso_label="NEODESK_OS"
iso_publisher="NeoDesk OS <https://github.com/RandyNorthrup/neodesk>"
iso_application="NeoDesk OS Live & Turnkey Installer"
iso_version="0.1.0"
install_dir="arch"
buildmodes=('iso')
bootmodes=('bios.syslinux.mbr' 'bios.syslinux.eltorito' 'uefi-x64.systemd-boot.esp' 'uefi-x64.systemd-boot.eltorito')
arch="x86_64"
pacman_conf="pacman.conf"
airootfs_image_type="squashfs"
airootfs_image_tool_options=('-comp' 'zstd' '-Xcompression-level' '15' '-b' '1M')
file_permissions=(
	["/etc/shadow"]="0:0:400"
	["/etc/gshadow"]="0:0:400"
	["/root"]="0:0:750"
	["/etc/sudoers.d/10-neodesk-live"]="0:0:440"
)
