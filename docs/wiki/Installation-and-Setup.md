# Installation & Setup

NeoDesk is available **both** as a **bootable standalone Arch-based OS ISO (NeoDesk OS)** and as a **single-command turnkey install** on existing Arch Linux systems—all compiled from a 29-crate Rust workspace (20 binaries, zero Python runtime dependencies).

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-sand-installer.png" alt="NeoDesk OS Centered Sand Frosted-Glass Installer" width="88%">
</p>

---

## Option 1: Bootable NeoDesk OS ISO (UEFI & Legacy BIOS)

Download a QEMU-verified NeoDesk OS ISO directly (both editions install the exact same complete NeoDesk OS):

| Edition | Size | Best For | Direct Download |
|---|---:|---|---|
| **Direct Online Live ISO** | **1.7 GiB** | Fast download directly from GitHub Releases (bootstraps the latest signed `[neodesk]` packages & full gaming/console stack online during setup) | [`neodesk-os-online-0.2.10-x86_64.iso`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.10/neodesk-os-online-0.2.10-x86_64.iso) |
| **Full Offline Live ISO** | **4.2 GiB** | Air-gapped / 100% offline installs (all kernels, GPU drivers, Steam, Wine & emulators preloaded) | [**`neodesk-os-0.2.0-x86_64.iso`**](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.0/neodesk-os-0.2.0-x86_64.iso) *(Cloudflare R2)* |

Works on 64-bit PCs with an Intel Core (4th gen or newer) or AMD Ryzen processor. Any other processor needs AVX2. Turn off Secure Boot before you start from the USB stick. Every release is on the [Releases](https://github.com/RandyNorthrup/neodesk/releases) page.

Verify your download with the checksum file for that ISO, [`ISO-SHA512SUMS`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.10/ISO-SHA512SUMS) (online) or [`SHA512SUMS`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.0/SHA512SUMS) (offline):

```sh
sha512sum -c --ignore-missing ISO-SHA512SUMS   # online ISO
sha512sum -c --ignore-missing SHA512SUMS       # offline ISO
```

Boot the ISO from your BIOS/UEFI boot menu for a **QEMU-verified (UEFI OVMF & Legacy SeaBIOS) completely silent, zero-GRUB, zero-VT-text** boot directly into the animated **Arc Burst Eclipse** Sand Plymouth splash (`plymouth quit --retain-splash` with `plymouth-quit-wait` greetd coordination), silent `neodesk-comp --greeter --quiet` login screen, and seamless desktop handoff — no boot menus, no kernel scroll, no terminal flashes before or after signing in:

1. **Step 1 · Storage:** Pick any disk or partition (live USB automatically excluded; destructive confirmation shown for existing data) — or expand **Advanced: Resize or Move Partition** to non-destructively shrink or shift an existing NTFS, ext2/3/4, or Btrfs partition with a live visual split bar, 4 GB safety headroom, and crash-safe `sfdisk --move-data` backup log. Optionally toggle **CNSA 2.0 LUKS2 AES-256-XTS** disk encryption with an automatic **256-bit Recovery Key** saved `0600` to `~/Desktop/NeoDesk-Recovery-Key.txt`.
2. **Step 2 · Optional Software:** Base OS installation starts immediately in the background while you expand **10 per-category dropdowns** (155 verified official Arch packages across **PC Gaming Suite**, **Productivity & Office**, **Creative Studio**, **Developer Tools**, **Browsers & Communication**, **Media & Streaming**, **Networking & Utilities**, **Penetration Testing & Security**, **Reverse Engineering**, and **Console & Retro Systems**) with individual checkboxes and per-category **Select All / Deselect All** installed in parallel.
3. **Step 3 · Accounts:** Create your primary administrator, optionally add additional standard/administrator users (`+ Add User`), and toggle the optional sandboxed passwordless **Guest Account**.
4. **Showcase, Silent Reboot & First-Run Onboarding + Data Restore:** Browse the interactive NeoDesk OS visual showcase while final packages finish, then reboot silently straight into `neodesk-greeter` (password, Touch ID, or optional 4/6/alphanumeric PIN). On your first login, **NeoDesk First-Run Setup (`neodesk-setup`)** launches automatically so you can pick your theme/wallpaper and optionally restore users, files, browser profiles, app settings, and apps from any **Windows drive, Mac drive, Time Machine backup, or BitLocker/FileVault/LUKS encrypted drive**.

Build your own signed repository and either bootable ISO locally:

```sh
just repo
just iso-online   # <2.0 GiB Direct Online Live ISO
just iso          # 4.2 GiB Full Offline Live ISO
```

Try the installer safely on your desktop without touching any disk:

```sh
neodesk-installer --demo
```

---

## Option 2: Single-Command Turnkey Install on Existing Arch Linux

```sh
curl -fsSL https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/install.sh | bash
```

Or from a local checkout:

```sh
git clone https://github.com/RandyNorthrup/neodesk.git
cd neodesk
./install.sh
```

`install.sh` automatically builds and installs all **20 native binaries**, `pam_neodesk_pin.so`, all core Arch runtime & gaming packages (`wine`, `umu-launcher`, `innoextract`, `scx-scheds`, `gamescope`, `mangohud`, `qt6-wayland`, `plymouth`, `greetd`, audio/network/biometrics/sandboxing), **5 theme-matched Arc Burst Eclipse Plymouth themes**, **20** bespoke Fluent app icons + Win11 icon theme, silent `greetd` + `neodesk-comp --greeter --quiet`, systemd user presets, kernel `ntsync` + `binfmt_misc`, pro-audio realtime limits (`/etc/security/limits.d/98-neodesk-audio.conf`), and launches **First-Run Setup** (`neodesk setup`).

---

## Updating NeoDesk & System Packages

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/settings-updates.png" alt="NeoDesk Settings — System Updates" width="88%">
</p>

Open **Settings → System updates** (or **App Store → Updates**) for one-click updates with zero manual terminal commands:
- **Signed `[neodesk]` Pacman Repository:** Every NeoDesk OS installation pulls signed packages automatically from the zero-egress Cloudflare R2 `[neodesk]` repository secured by **`neodesk-keyring`** (Ed25519 PGP + NIST FIPS 204 ML-DSA-87 under strict `SigLevel = Required DatabaseRequired`, with automatic Btrfs pre-update snapshots when installed on Btrfs).
- **Install all system updates:** Runs a Polkit-authenticated upgrade covering NeoDesk custom packages, Arch security/system updates, Flatpak apps, firmware (`fwupd`), and Windows/Office runtimes together directly in Settings (with an optional **Review updates in Terminal** mode for power users).

---

## Verify Installation & Services

```sh
neodesk ping
neodesk config check
neodesk setup --check-components
```

---

## Clean Uninstall

```sh
neodesk theme restore
systemctl --user disable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service
sudo pacman -Rns neodesk
```
