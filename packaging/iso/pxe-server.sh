#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# NeoDesk OS zero-conflict LAN PXE boot & live install monitoring server.
#
# Runs:
#   1. dnsmasq in pure proxyDHCP + TFTP mode (NEVER conflicts with your router's DHCP or DNS)
#      serving UEFI x86_64 (`ipxe.efi`), UEFI i386, and Legacy BIOS (`ipxe.pxe`).
#   2. nbd-server exporting the ISO read-only so any laptop (4 GB+ RAM) boots in seconds
#      without needing to buffer a 5 GB image into RAM.
#   3. pxe-monitor-server.py serving `/boot.ipxe` + `/arch/...` over HTTP and streaming live
#      hardware inventory, `journalctl`, and `/var/log/neodesk-installer.log` telemetry.
#
# Requires: dnsmasq, ipxe, nbd, python3, util-linux (mount/losetup).
# Usage: sudo packaging/iso/pxe-server.sh <path/to/neodesk-os.iso> [INTERFACE]
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
iso_path="${1:-}"
iface="${2:-}"
http_port="${NEODESK_PXE_HTTP_PORT:-8080}"
monitor_port="${NEODESK_PXE_MONITOR_PORT:-8081}"
nbd_export="neodesk"
session_dir="${NEODESK_PXE_SESSION_DIR:-/run/neodesk-pxe}"

if [ "$(id -u)" -ne 0 ]; then
	echo "pxe-server: run as root (needed for proxyDHCP port 67/4011, TFTP port 69, and ISO loop mount)" >&2
	exit 1
fi

if [ -z "$iso_path" ] || [ ! -f "$iso_path" ]; then
	echo "Usage: sudo $0 <path/to/neodesk-os.iso> [INTERFACE]" >&2
	exit 1
fi
iso_path="$(realpath "$iso_path")"

for tool in dnsmasq nbd-server python3 mount umount ip ssh-keygen; do
	if ! command -v "$tool" >/dev/null 2>&1; then
		echo "pxe-server: missing required tool '$tool' (install dnsmasq, ipxe, nbd, openssh)" >&2
		exit 1
	fi
done

for bin in /usr/share/ipxe/x86_64/ipxe.efi /usr/share/ipxe/i386/ipxe.efi /usr/share/ipxe/ipxe.pxe; do
	if [ ! -f "$bin" ]; then
		echo "pxe-server: missing iPXE bootloader '$bin' (install Arch package 'ipxe')" >&2
		exit 1
	fi
done

# Auto-detect the primary IPv4 LAN interface if not explicitly provided.
if [ -z "$iface" ]; then
	iface="$(ip -4 route show default | awk '{print $5; exit}')"
fi
if [ -z "$iface" ]; then
	echo "pxe-server: could not determine default network interface — pass it as arg 2" >&2
	exit 1
fi

cidr="$(ip -4 -o addr show dev "$iface" scope global | awk '{print $4; exit}')"
if [ -z "$cidr" ]; then
	echo "pxe-server: interface '$iface' has no global IPv4 address" >&2
	exit 1
fi
host_ip="${cidr%/*}"
subnet="$(python3 -c 'import ipaddress, sys; print(ipaddress.IPv4Interface(sys.argv[1]).network)' "$cidr")"
net_addr="${subnet%/*}"

iso_mnt="$session_dir/iso"
tftp_dir="$session_dir/tftp"
log_dir="$session_dir/logs"
token_file="$session_dir/token"
ssh_key="$session_dir/pxe_ed25519"
dnsmasq_conf="$session_dir/dnsmasq.conf"
nbd_conf="$session_dir/nbd.conf"

pids=()
cleanup() {
	for pid in "${pids[@]}"; do
		kill "$pid" 2>/dev/null || true
	done
	wait 2>/dev/null || true
	if mountpoint -q "$iso_mnt" 2>/dev/null; then
		umount "$iso_mnt" 2>/dev/null || true
	fi
}
trap cleanup EXIT INT TERM

mkdir -p "$iso_mnt" "$tftp_dir" "$log_dir"
chmod 755 "$session_dir" "$log_dir"

if mountpoint -q "$iso_mnt"; then
	umount "$iso_mnt"
fi
mount -o loop,ro "$iso_path" "$iso_mnt"

if [ ! -f "$iso_mnt/arch/boot/x86_64/vmlinuz-linux-zen" ] || [ ! -f "$iso_mnt/arch/boot/x86_64/initramfs-linux-zen.img" ]; then
	echo "pxe-server: ISO does not contain NeoDesk arch/boot/x86_64/vmlinuz-linux-zen" >&2
	exit 1
fi

# Stage iPXE bootloaders & automatic chainload script (`autoexec.ipxe`) into TFTP root.
cp -f /usr/share/ipxe/x86_64/ipxe.efi "$tftp_dir/ipxe-x86_64.efi"
cp -f /usr/share/ipxe/i386/ipxe.efi "$tftp_dir/ipxe-i386.efi"
cp -f /usr/share/ipxe/ipxe.pxe "$tftp_dir/ipxe.pxe"
cat >"$tftp_dir/autoexec.ipxe" <<EOF
#!ipxe
echo NeoDesk OS iPXE autoexec: using active PXE interface...
isset \${ip} || dhcp
chain http://${host_ip}:${http_port}/boot.ipxe
EOF
chmod 644 "$tftp_dir/autoexec.ipxe"

# Generate ephemeral session token & ephemeral Ed25519 SSH keypair (never committed or reused).
umask 077
python3 -c 'import secrets; print(secrets.token_hex(24))' >"$token_file"
chmod 600 "$token_file"
rm -f "$ssh_key" "${ssh_key}.pub"
ssh-keygen -q -t ed25519 -N "" -C "neodesk-pxe-ephemeral" -f "$ssh_key"
chmod 600 "$ssh_key"
chmod 644 "${ssh_key}.pub"
umask 022

# Configure read-only NBD server for instant low-RAM streaming of the ISO.
cat >"$nbd_conf" <<EOF
[generic]
listenaddr = ${host_ip}
port = 10809
allowlist = true

[${nbd_export}]
exportname = ${iso_path}
readonly = true
copyonwrite = false
EOF

# Configure dnsmasq in pure proxyDHCP + TFTP mode (port=0 disables DNS; router keeps DHCP).
cat >"$dnsmasq_conf" <<EOF
port=0
interface=${iface}
bind-interfaces
log-dhcp
log-facility=${log_dir}/dnsmasq.log
enable-tftp
tftp-root=${tftp_dir}

# ProxyDHCP only: never leases IPs, never conflicts with the LAN router.
dhcp-range=${net_addr},proxy

# Distinguish iPXE from initial NIC PXE firmware.
dhcp-userclass=set:ipxe,iPXE
dhcp-match=set:ipxe,175
dhcp-match=set:efi-x86_64,option:client-arch,7
dhcp-match=set:efi-bc,option:client-arch,9
dhcp-match=set:efi-i386,option:client-arch,6
dhcp-match=set:bios,option:client-arch,0

# Stage 1 (NIC PXE ROM): serve architecture-matched iPXE binary over TFTP immediately.
pxe-prompt="NeoDesk OS PXE",0
pxe-service=tag:!ipxe,tag:efi-x86_64,X86-64_EFI,"NeoDesk OS PXE (UEFI x86_64)",ipxe-x86_64.efi
pxe-service=tag:!ipxe,tag:efi-bc,BC_EFI,"NeoDesk OS PXE (UEFI x86_64)",ipxe-x86_64.efi
pxe-service=tag:!ipxe,tag:efi-i386,IA32_EFI,"NeoDesk OS PXE (UEFI i386)",ipxe-i386.efi
pxe-service=tag:!ipxe,tag:bios,X86PC,"NeoDesk OS PXE (Legacy BIOS)",ipxe.pxe

# Stage 2 (iPXE): chainload NeoDesk OS menu & kernel/initrd over high-speed HTTP.
dhcp-boot=tag:ipxe,http://${host_ip}:${http_port}/boot.ipxe
EOF

echo "=== Starting NeoDesk OS PXE Boot & Live Install Monitor ==="
echo "  ISO       : $iso_path ($(du -h "$iso_path" | cut -f1))"
echo "  Interface : $iface ($host_ip, subnet $subnet)"
echo "  NBD       : nbd://${host_ip}:10809/${nbd_export} (read-only)"
echo "  iPXE URL  : http://${host_ip}:${http_port}/boot.ipxe"
echo "  Monitor   : http://${host_ip}:${monitor_port}/v1/health"
echo "  Live log  : ${log_dir}/live.log"
echo "  SSH key   : ${ssh_key} (use: ssh -i ${ssh_key} root@<target-ip>)"
echo "==========================================================="

nbd-server -n -C "$nbd_conf" >"${log_dir}/nbd.log" 2>&1 &
pids+=("$!")

python3 -u "$here/pxe-monitor-server.py" \
	--bind "$host_ip" \
	--subnet "$subnet" \
	--iso-root "$iso_mnt" \
	--log-dir "$log_dir" \
	--http-port "$http_port" \
	--monitor-port "$monitor_port" \
	--nbd-export "$nbd_export" \
	--token-file "$token_file" \
	--ssh-pubkey "${ssh_key}.pub" &
pids+=("$!")

dnsmasq --no-daemon --conf-file="$dnsmasq_conf" &
pids+=("$!")

wait -n "${pids[@]}"
