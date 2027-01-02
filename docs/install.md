# Installing NeoDesk

NeoDesk is a **pure native Rust + GTK 4** frosted-glass desktop environment and standalone Arch-based OS (**NeoDesk OS**). It runs natively on its own pure-Rust Wayland compositor (**`neodesk-comp`**) and ships as a single compiled Arch package (or bootable silent UEFI+BIOS ISO) with **zero Python runtime dependencies**, bundling all **21 native binaries**, `pam_neodesk_pin.so`, **16** packaged systemd user unit/timer/target files, full XDG Desktop Portals, PAM/Polkit policies, silent `greetd` greeter configuration, 5 bespoke 4K **Arc Burst Eclipse** wallpapers, 20 bespoke app SVG icons, 21 scalable console ROM MIME SVG icons, and 21 desktop entries.

---

## Option 1: Download a Bootable NeoDesk OS ISO (Silent UEFI + Legacy BIOS)

Both ISOs are QEMU-verified to boot silently (zero GRUB, zero kernel/VT text flash) through the animated **Arc Burst Eclipse** Sand Plymouth splash straight into the frosted-glass **Sand `neodesk-installer` GUI**, and produce the exact same complete NeoDesk OS installation:

| Edition | Size | Best For | Direct Download |
|---|---:|---|---|
| **Direct Online Live ISO** | **1.7 GiB** | Fast download directly from GitHub Releases (bootstraps the latest signed `[neodesk]` packages & gaming/console stack online) | [`neodesk-os-online-0.2.11-x86_64.iso`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.11/neodesk-os-online-0.2.11-x86_64.iso) *(GitHub Releases; see also [Latest Releases](https://github.com/RandyNorthrup/neodesk/releases/latest))* |
| **Full Offline Live ISO** | **5.3 GiB** | Air-gapped / 100% offline installs (all kernels, GPU drivers, Steam, Wine & emulators preloaded) | [`neodesk-os-0.2.11-x86_64.iso`](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.11/neodesk-os-0.2.11-x86_64.iso) *(Cloudflare R2)* |

Verify the Online ISO against GitHub Releases [`ISO-SHA512SUMS`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.11/ISO-SHA512SUMS), or verify either ISO against Cloudflare R2 [`SHA512SUMS`](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.11/SHA512SUMS):

```sh
# Online ISO (GitHub Releases)
sha512sum -c --ignore-missing ISO-SHA512SUMS

# Full Offline ISO or both ISOs (Cloudflare R2)
sha512sum -c --ignore-missing SHA512SUMS
```

Or build your own signed repository and either ISO locally:

```sh
just repo
just iso-online   # Direct Online Live ISO
just iso          # Full Offline Live ISO
```

Try the centered Sand frosted-glass installer safely without modifying disks via `neodesk-installer --demo`.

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

`install.sh` automatically compiles and installs all 21 native binaries (`CARGO_BUILD_JOBS=1` on low-RAM machines), installs all core Arch runtime & gaming packages (`wine`, `umu-launcher`, `innoextract`, `scx-scheds`, `gamescope`, `mangohud`, `qt6-wayland`, `plymouth`, `greetd`, networking, Bluetooth, audio, biometrics, sandboxing, screen recording), installs all 5 theme-matched Arc Burst Eclipse Plymouth themes and 20 bespoke Fluent app icons, registers ROM/Windows/Android MIME icons & thumbnailers, configures silent `greetd` + `neodesk-comp --greeter --quiet`, and launches **First-Run Setup & Cross-OS Data Restore (`neodesk setup`)** automatically on your first login.

---

## Requirements

- **OS & Compositor:** Arch Linux (or NeoDesk OS ISO) running NeoDesk's native **`neodesk-comp`** Wayland compositor (Hyprland remains supported as an optional backend via `[compositor] backend = "auto"`)
- **Runtime Libraries (installed automatically by `PKGBUILD`):**
  `glib2`, `gtk4>=4.24`, `gtk4-layer-shell`, `cairo`, `libglvnd`, `libnm`, `libsecret`, `libwireplumber`, `graphene`, `gdk-pixbuf2`, `pango`, `fontconfig`, `freetype2`, `harfbuzz`, `pixman`, `sqlite`, `libsoup3`, `libseccomp`, `pam`, `noto-fonts-emoji`, `app-fonts-neodesk` (from NeoDesk's own repository, or built from `packaging/app-fonts`)
- **Build Dependency:** `rust` (edition 2024, MSRV 1.99)
- **Recommended Optional Packages:**
  - `apfs-fuse` / `libfvde` (if restoring data from macOS APFS or FileVault 2 encrypted drives during onboarding or `neodesk setup --restore`; Windows BitLocker & Linux LUKS2 work out of the box via `cryptsetup`)
  - `retroarch` + console cores (for native 1-click Console ROM execution across 43 systems)
  - `gimp` ("Edit in GIMP" action in Image Viewer)

---

## Install from Source (Arch Package)

Building through `makepkg` compiles the entire 31-crate Rust workspace in release mode (`lto = "fat"`) and installs all 21 binaries, `pam_neodesk_pin.so`, systemd units, portal files, ROM MIME icons, desktop entries, PAM rules, and Polkit policies cleanly into pacman:

```sh
git clone https://github.com/RandyNorthrup/neodesk.git
cd neodesk
version=$(sed -n 's/^pkgver=//p' packaging/arch/PKGBUILD)
work=$(mktemp -d)
cp -R packaging/app-fonts "$work/"
(cd "$work/app-fonts" && makepkg --syncdeps --install --needed)
cp packaging/arch/PKGBUILD "$work/"
git archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk-$version.tar.gz" HEAD
(cd "$work" && CARGO_BUILD_JOBS=1 makepkg --syncdeps --install)
rm -rf "$work"
```

> **Tip:** On machines with 4+ cores you can omit `CARGO_BUILD_JOBS=1` for faster parallel compilation.

---

## Enable the Resident Services

NeoDesk ships **4 core resident desktop services** plus **12 background sync, bridge, and update units/timers** (all enabled automatically by `80-neodesk.preset` and `neodesk-session.target`):

| Service | Binary | Purpose |
|---|---|---|
| `neodesk-warm.service` | `neodesk-shell` | Resident desktop host (Dock, Launcher, Switcher, Settings, Task Manager, OSK, Emoji, Clipboard, Snap Zones, Notifications, Reminders scheduler, Polkit Agent, Idle, Night Light, Screenshots, Wallpaper) |
| `neodesk-bar.service` | `neodesk-bar` | Native Top Bar with workspace thumbnails, inline horizontal sliding tray drawer, Slide-Out Menu Bar & Smart Widget Strip, and 6 Control Center flyouts |
| `neodesk-indexer.service` | `neodesk-indexer` | Live `inotify` + SQLite FTS5 file indexer |
| `neodesk-explorer.service` | `neodesk-explorer` | Resident dual-pane File Explorer, `FileManager1`, and XDG `FileChooser` portal |
| `neodesk-android-sync.service` | `neodesk-compat` | Real-time native Applications sync for Google Play Store & Android apps |

The **ad blocker** is a system service (`neodesk-adblock.socket`, `neodesk-adblock.service`, and `neodesk-adblock-update.timer`) that stays off until it is switched on in the network flyout or in Settings → Network.

Enable the core session target (or individual services) in your graphical user session:

```sh
systemctl --user enable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service \
  neodesk-android-sync.service
```

Verify the desktop host responds:

```sh
neodesk ping
neodesk config check
```

The native Top Bar (`[bar] enabled = true`) is enabled by default in `~/.config/neodesk/config.toml`.

Run the interactive **First-Run Setup & Cross-OS Data Restore Wizard** at any time (or jump straight to Windows/Mac/Time Machine restore):

```sh
neodesk setup
neodesk setup --restore
```

For rapid development & prototyping without logging out, live-swap any updated shell/bar/compat/explorer/setup binary and reload compositor config/shortcuts cleanly:

```sh
scripts/dev-live-reload.sh all
```

---

## Keyboard Shortcuts (`neodesk-comp`)

`neodesk-comp` ships with a full default shortcut map editable live in **Settings → Keyboard & touchpad** (`~/.config/neodesk/shortcuts.toml`, viewable anytime via **`Super+H`** or **`Super+F1`**):

- **Core Shell:** `Super` tap / `Ctrl+Esc` (Arc Burst Dock), `Super+Space` / `Super+S` (Spotlight Launcher), `Alt+Tab` (switch windows), `Super+Tab` / `XF86LaunchA` (Window Switcher), `Super+H` / `Super+F1` (Shortcuts Overlay), `Super+G` (Game Mode), `Super+L` (Lock), `Super+C` (Close Window), `Super+Shift+E` (Log Out), `XF86PowerOff` (Power Menu)
- **Apps & Overlays:** `Super+Return` / `Super+Q` (Terminal), `Super+E` / `Super+F` (File Explorer), `Ctrl+Alt+Delete` / `Ctrl+Shift+Esc` (Task Manager), `Super+I` (Settings), `Super+U` (Accessibility Settings), `Super+Alt+M` (Slide-Out Menu Bar / Smart Widget Strip), `Super+V` / `Super+Shift+V` (Clipboard History), `Super+Ctrl+V` (Send Clipboard as Typed Text), `Super+Alt+S` (Snap Zones), `Super+.` / `Super+;` (Emoji & Symbol Picker), `Super+Shift+C` (Color Picker), `Super+Ctrl+K` (On-Screen Keyboard), `Alt+Shift+Super+3/4/5`, `Super+Shift+S`, `Super+Print`, `Alt+Print` & `Print` (Screenshots & Recording)
- **Window & Workspace Navigation:** `Super+Arrows` (Focus), `Super+Shift+Arrows` (Swap), `Super+Ctrl+Arrows` (Resize), `Super+1..9` (Switch Workspace), `Super+Shift+1..9` (Move Window)
- **Hardware Keys:** Media, Volume, Brightness, and Keyboard Backlight keys route automatically through `neodesk osd` (including on the lock screen).

*(Optional legacy Hyprland fallback: if running under Hyprland instead of `neodesk-comp`, bind the same `neodesk` commands in `~/.config/hypr/hyprland.lua`.)*

---

## Native Lock Screen & Login Greeter

### Lock Screen (`neodesk-lock`)

The package installs `/usr/bin/neodesk-lock` and `/etc/pam.d/neodesk-lock`. It uses Wayland `ext-session-lock-v1` directly with PAM + optional `fprintd` Touch ID verification. Lock your session via `neodesk power-menu` → **Lock**, idle timers (`idle.toml`), or `loginctl lock-session`.

### Silent Wayland Login Greeter (`neodesk-greeter` + `neodesk-comp --greeter --quiet` + `greetd`)

To replace SDDM/GDM with NeoDesk's silent, zero-VT-flash frosted-glass Wayland login screen (supporting password, Touch ID, and optional 4-digit, 6-digit, or alphanumeric PIN):

```sh
sudo pacman -S greetd
sudo cp /usr/share/neodesk/greetd.toml /etc/greetd/config.toml
sudo systemctl disable sddm 2>/dev/null || true
sudo systemctl enable greetd.service
```

Customize the greeter's theme, wallpaper, default session, or clock format in `/etc/neodesk/greeter.toml` (see [docs/config.md](config.md#etcneodeskgreetertoml)).

---

## XDG FileChooser Portal

The package installs `/usr/share/xdg-desktop-portal/portals/neodesk.portal`, `/usr/share/xdg-desktop-portal/neodesk-portals.conf`, and its D-Bus activation file so GTK, Qt, Firefox, and Electron apps open NeoDesk's File Explorer for Open/Save dialogs automatically under `neodesk-comp` with zero manual configuration. The same portal tells them NeoDesk's look: dark or light, the accent color, and less motion when NeoDesk's animations are reduced or off.

---

## Default Apps & Native Utilities

All **21** built-in `.desktop` entries register automatically:

- **Core Apps:** File Explorer (`org.neodesk.FileExplorer.desktop`), Terminal (`org.neodesk.Terminal.desktop`), PowerShell 7 (`org.neodesk.PowerShell.desktop`), Text Editor (`org.neodesk.TextEditor.desktop`), Notes (`org.neodesk.Notes.desktop`), Calculator (`org.neodesk.Calculator.desktop`)
- **Media & Viewers:** Image Viewer (`org.neodesk.ImageViewer.desktop`), Document Viewer (`org.neodesk.DocumentViewer.desktop`), Media Player (`org.neodesk.MediaPlayer.desktop`), Camera (`org.neodesk.Camera.desktop`)
- **App Stores & Compatibility:** App Store (`org.neodesk.AppStore.desktop`), Microsoft Store (`org.neodesk.MicrosoftStore.desktop`), Google Play Store (`org.neodesk.GooglePlayStore.desktop`), NeoDesk Games (`org.neodesk.Games.desktop`), Windows & ROM Runner (`org.neodesk.Compat.desktop`)
- **System & Hardware:** Settings (`neodesk-settings.desktop`), Task Manager (`neodesk-task-manager.desktop`), Device Manager (`org.neodesk.DeviceManager.desktop`), Target Drive Share (`org.neodesk.DriveShare.desktop`), Thunderbolt Cluster (`org.neodesk.Cluster.desktop`), First-Run Setup (`org.neodesk.Setup.desktop`)

Set NeoDesk File Explorer or Image Viewer as your system defaults in **Settings → Default apps**.

---

## Removing NeoDesk

```sh
neodesk theme restore
systemctl --user disable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service
sudo pacman -Rns neodesk
```

User configuration and state remain intact until you explicitly delete `~/.config/neodesk/`, `~/.local/state/neodesk/`, and `~/.local/share/neodesk/`.
