#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# NeoDesk one-command turnkey installer for Arch Linux.
#
# Installs the complete NeoDesk desktop environment in a single run:
#   - All native Rust + GTK 4 binaries (compositor, shell, bar, File Explorer,
#     Lock Screen, Greeter, Settings, Task Manager, App Store, Windows/Gaming
#     compatibility manager, and built-in apps)
#   - Every mandatory system dependency (Wine 11, XWayland, scx_lavd, gamescope,
#     MangoHud, greetd, cage, NetworkManager, BlueZ, PipeWire, Keyring, UPower,
#     Power Profiles, fprintd, Bubblewrap, Screen Recording, icon themes)
#   - Win11 icon theme for File Explorer
#   - Resident systemd user services, kernel ntsync & MZ binfmt_misc, and greetd
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/install.sh | bash
#   ./install.sh [--from-source | --release] [--keep-dm]
set -euo pipefail

REPO="RandyNorthrup/neodesk"
RAW_BASE="https://raw.githubusercontent.com/${REPO}/main"
MODE="auto"
KEEP_DM=0

while (($# > 0)); do
	case "$1" in
	--from-source) MODE="source" ;;
	--release) MODE="release" ;;
	--keep-dm) KEEP_DM=1 ;;
	-h | --help)
		cat <<'EOF'
NeoDesk one-command turnkey installer

Usage:
  curl -fsSL https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/install.sh | bash
  ./install.sh [--from-source | --release] [--keep-dm]

Options:
  --from-source  Build and install from the current NeoDesk git checkout
  --release      Download and install the latest signed GitHub Release package
  --keep-dm      Keep your current display manager instead of configuring greetd
  -h, --help     Show this help message
EOF
		exit 0
		;;
	*)
		echo "neodesk install: unknown option '$1' (try --help)" >&2
		exit 2
		;;
	esac
	shift
done

if [ "$(id -u)" -eq 0 ]; then
	echo "neodesk install: run as your normal user (not root); sudo will be requested once." >&2
	exit 1
fi

if ! command -v pacman >/dev/null 2>&1; then
	echo "neodesk install: Arch Linux (pacman) is required." >&2
	exit 1
fi

echo "==> Installing NeoDesk complete desktop system..."
sudo -v

SCRIPT_DIR=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
	SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi

if [ "$MODE" = "auto" ]; then
	if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/packaging/arch/PKGBUILD" ] && [ -d "$SCRIPT_DIR/.git" ]; then
		MODE="source"
	else
		MODE="release"
	fi
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

install_from_source() {
	local root="$SCRIPT_DIR"
	local version
	version="$(sed -n 's/^pkgver=//p' "$root/packaging/arch/PKGBUILD")"
	echo "==> Building complete NeoDesk package ($version) from local checkout..."
	cp "$root/packaging/arch/PKGBUILD" "$WORK/PKGBUILD"
	cp "$root/packaging/arch/neodesk.install" "$WORK/neodesk.install"
	git -C "$root" archive --format=tar.gz --prefix="neodesk-$version/" -o "$WORK/neodesk-$version.tar.gz" HEAD
	(
		cd "$WORK"
		CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" makepkg --syncdeps --noconfirm
	)
	local pkgs=("$WORK"/neodesk-[0-9]*.pkg.tar.zst)
	sudo pacman -U --noconfirm "${pkgs[0]}"
}

install_from_release() {
	echo "==> Fetching latest NeoDesk Arch release..."
	sudo pacman -Sy --noconfirm --needed curl jq >/dev/null
	local urls
	urls="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" | jq -r '
		(.assets // [] | map({(.name): .browser_download_url}) | add // {}) as $assets
		| [($assets | to_entries | map(select(.key | startswith("neodesk-") and endswith(".pkg.tar.zst"))) | first | .value // ""),
		   ($assets["SHA256SUMS"] // ""),
		   ($assets["SHA256SUMS.sigstore.json"] // "")]
		| if .[0] == "" or .[1] == "" then error("No Arch package or SHA256SUMS found in latest GitHub release") else .[] end
	')"
	local pkg_url sums_url sig_url pkg_name
	pkg_url="$(printf '%s\n' "$urls" | sed -n '1p')"
	sums_url="$(printf '%s\n' "$urls" | sed -n '2p')"
	sig_url="$(printf '%s\n' "$urls" | sed -n '3p')"
	pkg_name="$(basename "$pkg_url")"
	curl -fsSL -o "$WORK/$pkg_name" "$pkg_url"
	curl -fsSL -o "$WORK/SHA256SUMS" "$sums_url"
	if [ -n "$sig_url" ] && command -v cosign >/dev/null 2>&1; then
		curl -fsSL -o "$WORK/SHA256SUMS.sigstore.json" "$sig_url"
		echo "==> Verifying Sigstore keyless release signature..."
		cosign verify-blob \
			--bundle "$WORK/SHA256SUMS.sigstore.json" \
			--certificate-identity-regexp "^https://github\\.com/${REPO}/" \
			--certificate-oidc-issuer "https://token.actions.githubusercontent.com" \
			"$WORK/SHA256SUMS"
	fi
	echo "==> Verifying package SHA-256 checksum..."
	(cd "$WORK" && sha256sum --check --ignore-missing SHA256SUMS)
	echo "==> Installing NeoDesk and all mandatory system components..."
	sudo pacman -Syu --noconfirm
	sudo pacman -U --noconfirm "$WORK/$pkg_name"
}

install_win11_icons() {
	if pacman -Q win11-icon-theme >/dev/null 2>&1; then
		return 0
	fi
	echo "==> Installing File Explorer Win11 icon theme..."
	local icon_work="$WORK/win11-icons"
	mkdir -p "$icon_work"
	if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/packaging/win11-icons/PKGBUILD" ]; then
		cp "$SCRIPT_DIR/packaging/win11-icons/PKGBUILD" "$icon_work/PKGBUILD"
	else
		curl -fsSL -o "$icon_work/PKGBUILD" "${RAW_BASE}/packaging/win11-icons/PKGBUILD"
	fi
	(cd "$icon_work" && makepkg --syncdeps --noconfirm)
	sudo pacman -U --noconfirm "$icon_work"/win11-icon-theme-neodesk-*.pkg.tar.zst
}

install_powershell() {
	if command -v pwsh >/dev/null 2>&1; then
		if [ -f /usr/share/neodesk/os/neodesk-profile.ps1 ] && [ -d /opt/microsoft/powershell/7 ]; then
			sudo install -Dm644 /usr/share/neodesk/os/neodesk-profile.ps1 /opt/microsoft/powershell/7/profile.ps1
		fi
		return 0
	fi
	echo "==> Installing Microsoft PowerShell 7 (pwsh)..."
	if sudo pacman -S --noconfirm --needed powershell-neodesk >/dev/null 2>&1; then
		if [ -f /usr/share/neodesk/os/neodesk-profile.ps1 ] && [ -d /opt/microsoft/powershell/7 ]; then
			sudo install -Dm644 /usr/share/neodesk/os/neodesk-profile.ps1 /opt/microsoft/powershell/7/profile.ps1
		fi
		return 0
	fi
	local ps_work="$WORK/powershell"
	mkdir -p "$ps_work"
	if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/packaging/powershell/PKGBUILD" ]; then
		cp "$SCRIPT_DIR/packaging/powershell/PKGBUILD" "$SCRIPT_DIR/packaging/powershell/powershell-neodesk.install" "$ps_work/"
	else
		curl -fsSL -o "$ps_work/PKGBUILD" "${RAW_BASE}/packaging/powershell/PKGBUILD"
		curl -fsSL -o "$ps_work/powershell-neodesk.install" "${RAW_BASE}/packaging/powershell/powershell-neodesk.install"
	fi
	(cd "$ps_work" && makepkg --syncdeps --noconfirm)
	sudo pacman -U --noconfirm "$ps_work"/powershell-neodesk-*.pkg.tar.zst
	if [ -f /usr/share/neodesk/os/neodesk-profile.ps1 ] && [ -d /opt/microsoft/powershell/7 ]; then
		sudo install -Dm644 /usr/share/neodesk/os/neodesk-profile.ps1 /opt/microsoft/powershell/7/profile.ps1
	fi
}

install_plangothic_fonts() {
	if [ -f /usr/share/fonts/plangothic/PlangothicP1-Regular.ttf ] &&
		[ -f /usr/share/fonts/plangothic/PlangothicP2-Regular.ttf ] &&
		[ -e /etc/fonts/conf.d/90-plangothic-fallback.conf ]; then
		return 0
	fi
	echo "==> Installing Plangothic P1 & P2 CJK Extensions B-I fallback fonts (plangothic-fonts-neodesk)..."
	if sudo pacman -S --noconfirm --needed plangothic-fonts-neodesk >/dev/null 2>&1; then
		return 0
	fi
	local pg_work="$WORK/plangothic"
	mkdir -p "$pg_work"
	if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/packaging/plangothic/PKGBUILD" ]; then
		cp "$SCRIPT_DIR/packaging/plangothic/PKGBUILD" \
			"$SCRIPT_DIR/packaging/plangothic/90-plangothic-fallback.conf" "$pg_work/"
	else
		curl -fsSL -o "$pg_work/PKGBUILD" "${RAW_BASE}/packaging/plangothic/PKGBUILD"
		curl -fsSL -o "$pg_work/90-plangothic-fallback.conf" \
			"${RAW_BASE}/packaging/plangothic/90-plangothic-fallback.conf"
	fi
	(cd "$pg_work" && makepkg --syncdeps --noconfirm)
	sudo pacman -U --noconfirm "$pg_work"/plangothic-fonts-neodesk-*.pkg.tar.zst
}

install_app_fonts() {
	if [ -f /usr/share/fonts/app-fonts-neodesk/NeoDeskUI.ttf ]; then
		return 0
	fi
	echo "==> Installing the fonts for Windows apps (app-fonts-neodesk)..."
	if sudo pacman -Sy --noconfirm --needed app-fonts-neodesk >/dev/null 2>&1; then
		return 0
	fi
	if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/packaging/app-fonts/PKGBUILD" ]; then
		cp -R "$SCRIPT_DIR/packaging/app-fonts" "$WORK/"
	else
		curl -fsSL "https://github.com/$REPO/archive/refs/heads/main.tar.gz" |
			bsdtar -xf - -C "$WORK" --strip-components=2 '*/packaging/app-fonts'
	fi
	(cd "$WORK/app-fonts" && makepkg --syncdeps --noconfirm)
	sudo pacman -U --noconfirm "$WORK"/app-fonts/app-fonts-neodesk-*.pkg.tar.zst
}

install_ggml_rpc() {
	if [ -f /usr/lib/ggml/libggml-rpc.so ] && [ -x /usr/bin/ggml-rpc-server ]; then
		return 0
	fi
	echo "==> Installing NeoDesk Thunderbolt Cluster LLM RPC backend (ggml-rpc-neodesk)..."
	if sudo pacman -S --noconfirm --needed ggml-rpc-neodesk >/dev/null 2>&1; then
		return 0
	fi
	local rpc_work="$WORK/ggml-rpc"
	mkdir -p "$rpc_work"
	if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/packaging/ggml-rpc/PKGBUILD" ]; then
		cp "$SCRIPT_DIR/packaging/ggml-rpc/PKGBUILD" "$rpc_work/PKGBUILD"
	else
		curl -fsSL -o "$rpc_work/PKGBUILD" "${RAW_BASE}/packaging/ggml-rpc/PKGBUILD"
	fi
	(cd "$rpc_work" && makepkg --syncdeps --noconfirm)
	sudo pacman -U --noconfirm "$rpc_work"/ggml-rpc-neodesk-*.pkg.tar.zst
}

enable_multilib_repo() {
	if ! grep -Eq '^[[:space:]]*\[multilib\]' /etc/pacman.conf; then
		echo "==> Enabling Arch [multilib] repository for 32-bit Windows & Vulkan support..."
		if [ ! -f /etc/pacman.conf.before-neodesk ]; then
			sudo cp /etc/pacman.conf /etc/pacman.conf.before-neodesk
		fi
		sudo sed -i '/^#\[multilib\]/{N;s/^#\[multilib\]\n#Include/[multilib]\nInclude/}' /etc/pacman.conf
		sudo pacman -Sy --noconfirm >/dev/null 2>&1 || true
	fi
}

install_neodesk_keyring() {
	echo "==> Installing & trusting NeoDesk OS PGP signing keyring..."
	local kr_dir="/usr/share/pacman/keyrings"
	if [ -n "${SCRIPT_DIR:-}" ] && [ -f "$SCRIPT_DIR/packaging/repo/neodesk-keyring/neodesk.gpg" ]; then
		sudo install -Dm644 "$SCRIPT_DIR/packaging/repo/neodesk-keyring/neodesk.gpg" "$kr_dir/neodesk.gpg"
		sudo install -Dm644 "$SCRIPT_DIR/packaging/repo/neodesk-keyring/neodesk-trusted" "$kr_dir/neodesk-trusted"
		sudo install -Dm644 "$SCRIPT_DIR/packaging/repo/neodesk-keyring/neodesk-revoked" "$kr_dir/neodesk-revoked"
		if [ -f "$SCRIPT_DIR/packaging/repo/neodesk-keyring/neodesk-mldsa87.pub" ]; then
			sudo install -Dm644 "$SCRIPT_DIR/packaging/repo/neodesk-keyring/neodesk-mldsa87.pub" "$kr_dir/neodesk-mldsa87.pub"
		fi
	else
		local kr_work="$WORK/neodesk-keyring"
		mkdir -p "$kr_work"
		curl -fsSL -o "$kr_work/neodesk.gpg" "${RAW_BASE}/packaging/repo/neodesk-keyring/neodesk.gpg"
		curl -fsSL -o "$kr_work/neodesk-trusted" "${RAW_BASE}/packaging/repo/neodesk-keyring/neodesk-trusted"
		curl -fsSL -o "$kr_work/neodesk-revoked" "${RAW_BASE}/packaging/repo/neodesk-keyring/neodesk-revoked"
		curl -fsSL -o "$kr_work/neodesk-mldsa87.pub" "${RAW_BASE}/packaging/repo/neodesk-keyring/neodesk-mldsa87.pub"
		sudo install -Dm644 "$kr_work/neodesk.gpg" "$kr_dir/neodesk.gpg"
		sudo install -Dm644 "$kr_work/neodesk-trusted" "$kr_dir/neodesk-trusted"
		sudo install -Dm644 "$kr_work/neodesk-revoked" "$kr_dir/neodesk-revoked"
		sudo install -Dm644 "$kr_work/neodesk-mldsa87.pub" "$kr_dir/neodesk-mldsa87.pub"
	fi
	sudo pacman-key --init
	sudo pacman-key --populate neodesk
	sudo pacman-key --lsign-key 8BF83094A2916B445502C525C3576DEB0EE55194
}

configure_neodesk_update_repo() {
	echo "==> Configuring NeoDesk OS signed update channel (Cloudflare global CDN)..."
	install_neodesk_keyring
	local mirror_src=""
	if [ -n "${SCRIPT_DIR:-}" ] && [ -f "$SCRIPT_DIR/data/os/pacman/neodesk-mirrorlist" ]; then
		mirror_src="$SCRIPT_DIR/data/os/pacman/neodesk-mirrorlist"
	fi
	if [ ! -f /etc/pacman.d/neodesk-mirrorlist ]; then
		if [ -n "$mirror_src" ]; then
			sudo install -Dm644 "$mirror_src" /etc/pacman.d/neodesk-mirrorlist
		else
			# shellcheck disable=SC2016
			printf '# NeoDesk OS Signed Binary Repository Mirrorlist (Cloudflare Workers + R2, $0 egress).\nServer = https://neodesk-updates.objectipy.workers.dev/stable/$arch\n' |
				sudo tee /etc/pacman.d/neodesk-mirrorlist >/dev/null
			sudo chmod 644 /etc/pacman.d/neodesk-mirrorlist
		fi
	fi
	if ! grep -Eq '^[[:space:]]*\[neodesk\]' /etc/pacman.conf; then
		if [ ! -f /etc/pacman.conf.before-neodesk ]; then
			sudo cp /etc/pacman.conf /etc/pacman.conf.before-neodesk
		fi
		printf '\n# NeoDesk OS official package & runtime updates\n[neodesk]\nSigLevel = Required DatabaseRequired\nInclude = /etc/pacman.d/neodesk-mirrorlist\n' |
			sudo tee -a /etc/pacman.conf >/dev/null
	else
		sudo sed -i '/^\[neodesk\]/,/^\[/{s/^SigLevel = Optional TrustAll$/SigLevel = Required DatabaseRequired/}' /etc/pacman.conf
	fi
}

# Arch packages that NeoDesk builds itself because they need a fix, where they are newer than Arch's.
install_own_builds() {
	echo "==> Taking NeoDesk's fixed builds of system packages where they are newer..."
	if ! sudo /usr/lib/neodesk/neodesk-helper own-builds; then
		echo "    Not possible now. The next system update tries again."
	fi
}

configure_multilib_and_32bit() {
	echo "==> Ensuring 32-bit Windows & Vulkan runtime support ([multilib] + [neodesk])..."
	enable_multilib_repo
	configure_neodesk_update_repo
	sudo pacman -Sy --noconfirm
	local header_pkgs=()
	for kpkg in linux linux-zen linux-lts linux-hardened; do
		if pacman -Q "$kpkg" >/dev/null 2>&1; then
			header_pkgs+=("${kpkg}-headers")
		fi
	done
	# `--ask 4` cleanly replaces stock wine/opencl-mesa with NeoDesk's patched equivalents without aborting.
	sudo pacman -S --noconfirm --needed --ask 4 \
		"${header_pkgs[@]}" \
		neodesk-keyring \
		lib32-vulkan-icd-loader lib32-mesa lib32-ocl-icd lib32-opencl-mesa ocl-icd opencl-mesa-neodesk unixodbc xcb-util-cursor \
		wine-neodesk ttf-carlito ttf-caladea ttf-liberation noto-fonts noto-fonts-cjk ttf-cascadia-code exfatprogs xfsprogs f2fs-tools udftools cups udisks2 \
		gvfs gvfs-mtp gvfs-gphoto2 gvfs-afc gvfs-smb gvfs-dnssd \
		networkmanager-openvpn networkmanager-openconnect networkmanager-strongswan networkmanager-l2tp strongswan networkmanager-vpnc networkmanager-pptp wireguard-tools dnsmasq samba llama-cpp ggml-vulkan vulkan-tools distcc sccache nvme-cli moonlight-qt \
		dkms hwdata pciutils usbutils libgphoto2 gphoto2 dfu-util libmbim libqmi evdi-dkms displaylink \
		gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugins-ugly \
		gst-libav gst-plugin-va gst-plugin-pipewire ffmpeg libva-utils libheif libavif libjxl dav1d x264 x265 libdvdcss \
		lib32-gnutls lib32-libpulse lib32-pipewire \
		openrgb liquidctl libratbag orca speech-dispatcher waydroid python-pyclip \
		umu-launcher innoextract qt5-wayland qt6-wayland dolphin-emu ppsspp mgba-qt mame scummvm dosbox
	pacman -Q wine-neodesk opencl-mesa-neodesk neodesk-keyring >/dev/null
}

configure_silent_boot() {
	if [ -f /usr/share/neodesk/os/plymouthd.conf ] && command -v plymouth-set-default-theme >/dev/null 2>&1; then
		echo "==> Configuring Arc Burst Eclipse silent boot animation..."
		# Preload the active DRM KMS driver in initramfs so Plymouth never races GPU initialization.
		local kms_mods=""
		for drv in /sys/class/drm/card*/device/driver; do
			[ -L "$drv" ] || continue
			local dname
			dname=$(basename "$(readlink -f "$drv")")
			case "$dname" in
			i915 | xe | amdgpu | radeon | nouveau | virtio_gpu)
				case " $kms_mods " in
				*" $dname "*) ;;
				*) kms_mods="${kms_mods:+$kms_mods }$dname" ;;
				esac
				;;
			nvidia)
				for nvmod in nvidia nvidia_modeset nvidia_uvm nvidia_drm; do
					case " $kms_mods " in
					*" $nvmod "*) ;;
					*) kms_mods="${kms_mods:+$kms_mods }$nvmod" ;;
					esac
				done
				;;
			esac
		done
		if [ -x /usr/lib/neodesk/neodesk-helper ]; then
			sudo /usr/lib/neodesk/neodesk-helper gpu-sync --apply >/dev/null 2>&1 || true
		fi
		if [ -n "$kms_mods" ]; then
			printf '# NeoDesk OS early KMS preload for instant graphical Plymouth splash\nMODULES+=(%s)\n' "$kms_mods" |
				sudo tee /etc/mkinitcpio.conf.d/98-neodesk-kms.conf >/dev/null
		fi
		if [ -f /etc/mkinitcpio.conf ] && ! grep -Eq '^HOOKS=.*plymouth' /etc/mkinitcpio.conf /etc/mkinitcpio.conf.d/*.conf 2>/dev/null; then
			if [ ! -f /etc/mkinitcpio.conf.before-neodesk ]; then
				sudo cp /etc/mkinitcpio.conf /etc/mkinitcpio.conf.before-neodesk
			fi
			sudo sed -i -E 's/^(HOOKS=\([^)]*\b(udev|systemd)\b)/\1 plymouth/' /etc/mkinitcpio.conf || true
		fi
		sudo install -Dm644 /usr/share/neodesk/os/plymouthd.conf /etc/plymouth/plymouthd.conf
		sudo plymouth-set-default-theme -R neodesk-slate || echo "warning: plymouth theme rebuild failed (check mkinitcpio output)" >&2
	fi
	if [ -f /etc/default/grub ] && command -v grub-mkconfig >/dev/null 2>&1; then
		echo "==> Configuring silent GRUB boot (preserving existing kernel parameters)..."
		if [ ! -f /etc/default/grub.before-neodesk ]; then
			sudo cp /etc/default/grub /etc/default/grub.before-neodesk
		fi
		sudo sed -i 's/^GRUB_TIMEOUT=.*/GRUB_TIMEOUT=2/' /etc/default/grub
		if grep -q '^GRUB_TIMEOUT_STYLE=' /etc/default/grub; then
			sudo sed -i 's/^GRUB_TIMEOUT_STYLE=.*/GRUB_TIMEOUT_STYLE=hidden/' /etc/default/grub
		else
			echo 'GRUB_TIMEOUT_STYLE=hidden' | sudo tee -a /etc/default/grub >/dev/null
		fi
		# Parse existing GRUB_CMDLINE_LINUX_DEFAULT in a subshell so single-quoted, double-quoted,
		# unquoted, and trailing-comment formats are all preserved intact (LUKS cryptdevice=, resume=,
		# etc.) and rewrite via awk ENVIRON to avoid sed metacharacter hazards (`H11` / Pass 4 `H`).
		if bash -n /etc/default/grub 2>/dev/null; then
			local cur_cmdline new_cmdline arg
			cur_cmdline="$(bash -c 'set -a; . /etc/default/grub 2>/dev/null; printf "%s" "${GRUB_CMDLINE_LINUX_DEFAULT-}"')"
			new_cmdline="$cur_cmdline"
			for arg in quiet loglevel=0 systemd.show_status=false rd.systemd.show_status=false udev.log_priority=3 rd.udev.log_level=0 vt.global_cursor_default=0 fbcon=nodefer splash plymouth.enable=1 plymouth.use-simpledrm; do
				case " $new_cmdline " in
				*" $arg "*) ;;
				*) new_cmdline="${new_cmdline:+$new_cmdline }$arg" ;;
				esac
			done
			local grub_tmp="$WORK/grub.new"
			NEW_CMDLINE="$new_cmdline" awk '
				BEGIN { done = 0 }
				/^[[:space:]]*GRUB_CMDLINE_LINUX_DEFAULT=/ {
					print "GRUB_CMDLINE_LINUX_DEFAULT=\"" ENVIRON["NEW_CMDLINE"] "\""
					done = 1
					next
				}
				{ print }
				END {
					if (!done) print "GRUB_CMDLINE_LINUX_DEFAULT=\"" ENVIRON["NEW_CMDLINE"] "\""
				}
			' /etc/default/grub >"$grub_tmp" && sudo install -Dm644 "$grub_tmp" /etc/default/grub
		fi
		sudo grub-mkconfig -o /boot/grub/grub.cfg || echo "warning: grub-mkconfig failed; verify /boot/grub/grub.cfg" >&2
	fi
}

configure_bluetooth() {
	if [ -f /etc/bluetooth/main.conf ]; then
		sudo sed -i \
			-e 's|^#\?AutoEnable=.*|AutoEnable=true|' \
			-e 's|^#\?FastConnectable\s*=.*|FastConnectable = true|' \
			-e 's|^#\?Experimental\s*=.*|Experimental = true|' \
			/etc/bluetooth/main.conf >/dev/null 2>&1 || true
	fi
}

configure_services() {
	echo "==> Enabling NeoDesk system and user services..."
	configure_bluetooth
	configure_neodesk_update_repo
	sudo modprobe ntsync >/dev/null 2>&1 || true
	sudo modprobe snd-seq >/dev/null 2>&1 || true
	sudo modprobe thunderbolt_net >/dev/null 2>&1 || true
	sudo sysctl --system >/dev/null 2>&1 || true
	sudo systemd-tmpfiles --create /usr/lib/tmpfiles.d/99-neodesk-perf.conf >/dev/null 2>&1 || true
	[ -x /usr/lib/neodesk/neodesk-cpu-epp ] && sudo /usr/lib/neodesk/neodesk-cpu-epp >/dev/null 2>&1 || true
	[ -x /usr/lib/neodesk/neodesk-sync-wine-mono ] && sudo /usr/lib/neodesk/neodesk-sync-wine-mono >/dev/null 2>&1 || true
	sudo systemctl disable NetworkManager-wait-online.service >/dev/null 2>&1 || true
	sudo rm -f /etc/udev/rules.d/70-neodesk-hardware.rules /etc/udev/rules.d/71-neodesk-rgb-peripherals.rules >/dev/null 2>&1 || true
	sudo udevadm control --reload-rules >/dev/null 2>&1 || true
	sudo udevadm trigger --subsystem-match=block --action=change >/dev/null 2>&1 || true
	sudo udevadm trigger --subsystem-match=power_supply --action=change >/dev/null 2>&1 || true
	sudo udevadm trigger --subsystem-match=drm --action=change >/dev/null 2>&1 || true
	sudo udevadm trigger --subsystem-match=usb --action=change >/dev/null 2>&1 || true
	sudo udevadm trigger --subsystem-match=hidraw --action=change >/dev/null 2>&1 || true
	sudo udevadm trigger --subsystem-match=i2c-dev --action=change >/dev/null 2>&1 || true
	sudo systemctl restart systemd-binfmt.service >/dev/null 2>&1 || true
	sudo update-mime-database /usr/share/mime >/dev/null 2>&1 || true
	sudo gtk-update-icon-cache -f /usr/share/icons/hicolor >/dev/null 2>&1 || true
	if [ -f /etc/nsswitch.conf ] && ! grep -q 'mdns_minimal' /etc/nsswitch.conf; then
		sudo sed -i -E 's/^(hosts:.*)\b(resolve|dns)\b/\1mdns_minimal [NOTFOUND=return] \2/' /etc/nsswitch.conf >/dev/null 2>&1 || true
	fi
	sudo systemctl enable --now \
		NetworkManager.service \
		firewalld.service \
		systemd-timesyncd.service
	if [ -x /usr/lib/neodesk/neodesk-clean-emulator-mimes ]; then
		sudo /usr/lib/neodesk/neodesk-clean-emulator-mimes >/dev/null 2>&1 || true
	fi
	for opt_unit in \
		bluetooth.service \
		avahi-daemon.socket \
		cups.socket \
		cups-browsed.service \
		pcscd.socket \
		ModemManager.service \
		bolt.service \
		power-profiles-daemon.service \
		scx_lavd.service \
		neodesk-restrictions.service \
		neodesk-restrictions-time.timer \
		seatd.service; do
		if [ -f "/usr/lib/systemd/system/${opt_unit}" ]; then
			sudo systemctl enable --now "$opt_unit" || echo "warning: could not enable optional unit ${opt_unit}" >&2
		fi
	done
	if [ -f /usr/lib/systemd/system/displaylink.service ]; then
		sudo systemctl enable displaylink.service >/dev/null 2>&1 || true
	fi
	if [ -f /usr/lib/systemd/system/neodesk-cluster-fabric@.service ]; then
		sudo systemctl enable neodesk-cluster-fabric@.service >/dev/null 2>&1 || true
	fi
	if command -v firewall-cmd >/dev/null 2>&1; then
		sudo firewall-cmd --reload >/dev/null 2>&1 || true
		sudo firewall-cmd --permanent --add-service=neodesk-pcvr >/dev/null 2>&1 || true
		sudo firewall-cmd --reload >/dev/null 2>&1 || true
	fi

	if [ "$KEEP_DM" -eq 0 ] && [ -f /usr/share/neodesk/greetd.toml ]; then
		if [ -f /etc/greetd/config.toml ] && [ ! -f /etc/greetd/config.toml.before-neodesk ]; then
			sudo cp /etc/greetd/config.toml /etc/greetd/config.toml.before-neodesk
		fi
		sudo install -Dm644 /usr/share/neodesk/greetd.toml /etc/greetd/config.toml
		if [ -f /usr/share/neodesk/pam-greetd ]; then
			if [ -f /etc/pam.d/greetd ] && [ ! -f /etc/pam.d/greetd.before-neodesk ]; then
				sudo cp /etc/pam.d/greetd /etc/pam.d/greetd.before-neodesk
			fi
			sudo install -Dm644 /usr/share/neodesk/pam-greetd /etc/pam.d/greetd
		fi
		configure_silent_boot
		sudo systemctl daemon-reload
		sudo systemctl enable --force greetd.service
	fi

	# Ensure Flathub is configured cleanly for 1-click App Store installs.
	if command -v flatpak >/dev/null 2>&1; then
		sudo flatpak remote-add --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo >/dev/null 2>&1 || true
		flatpak remote-add --if-not-exists --user flathub https://flathub.org/repo/flathub.flatpakrepo >/dev/null 2>&1 || true
	fi

	# Ensure password changes and sudo password auth keep login.keyring, KWallet, and sealed credentials synced.
	if [ -f /etc/pam.d/passwd ]; then
		grep -q 'pam_gnome_keyring.so' /etc/pam.d/passwd || printf '\n-password   optional    pam_gnome_keyring.so use_authtok\n' | sudo tee -a /etc/pam.d/passwd >/dev/null
		grep -q 'pam_kwallet5.so' /etc/pam.d/passwd || printf '%s\n' '-password   optional    pam_kwallet5.so use_authtok' | sudo tee -a /etc/pam.d/passwd >/dev/null
		grep -q 'pam_neodesk_pin.so' /etc/pam.d/passwd || printf '%s\n' '-password   optional    pam_neodesk_pin.so keyring_save' | sudo tee -a /etc/pam.d/passwd >/dev/null
	fi
	if [ -f /etc/pam.d/sudo ] && ! grep -q 'pam_neodesk_pin.so' /etc/pam.d/sudo; then
		sudo sed -i '/^auth[[:space:]]\+include[[:space:]]\+system-auth/a -auth\t\toptional\tpam_neodesk_pin.so keyring_save' /etc/pam.d/sudo || true
	fi

	if [ -n "${XDG_RUNTIME_DIR:-}" ] && systemctl --user status >/dev/null 2>&1; then
		systemctl --user daemon-reload || true
		# Clean legacy graphical-session.target / default.target / timers.target symlinks before re-enabling
		# under neodesk-session.target (#518).
		systemctl --user disable \
			neodesk-warm.service \
			neodesk-bar.service \
			neodesk-indexer.service \
			neodesk-explorer.service \
			neodesk-office-update.timer \
			neodesk-adobe-update.timer \
			neodesk-onedrive.timer \
			neodesk-usbmux-bridge.service \
			neodesk-ble-bridge.service \
			neodesk-android-sync.service \
			neodesk-vr-bridge.service \
			neodesk-headless-audio.service \
			neodesk-update-check.timer >/dev/null 2>&1 || true
		systemctl --user enable --now \
			gnome-keyring-daemon.socket \
			pipewire.socket \
			pipewire-pulse.socket \
			wireplumber.service || true
		systemctl --user enable \
			neodesk-warm.service \
			neodesk-bar.service \
			neodesk-indexer.service \
			neodesk-explorer.service \
			neodesk-office-update.timer \
			neodesk-adobe-update.timer \
			neodesk-onedrive.timer \
			neodesk-usbmux-bridge.service \
			neodesk-ble-bridge.service \
			neodesk-android-sync.service \
			neodesk-vr-bridge.service \
			neodesk-headless-audio.service \
			neodesk-update-check.timer || true
	fi
}

enable_multilib_repo
configure_neodesk_update_repo
# The neodesk package depends on these fonts.
install_app_fonts
if [ "$MODE" = "source" ]; then
	install_from_source
else
	install_from_release
fi

configure_multilib_and_32bit
install_win11_icons
install_powershell
install_plangothic_fonts
install_ggml_rpc
install_own_builds
configure_services

echo "==> Verifying installation..."
neodesk config check
neodesk setup --check-components
echo "==> Native Windows & Game Mode capabilities:"
neodesk compat --caps

cat <<'EOF'

NeoDesk is installed and ready.
  - All native apps, compositor, Windows app subsystem, Game Mode, and system services are configured.
  - Reboot or log out and select "NeoDesk" on the login screen (First-Run Setup opens automatically once).
EOF
