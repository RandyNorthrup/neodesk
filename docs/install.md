# Installing NeoDesk

NeoDesk is a **pure native Rust + GTK 4** frosted-glass desktop environment and standalone Arch-based OS (**NeoDesk OS**). It runs natively on its own pure-Rust Wayland compositor (**`neodesk-comp`**) and ships as a single compiled Arch package (or bootable silent UEFI+BIOS ISO) with **zero Python runtime dependencies**, bundling all **20 native binaries**, `pam_neodesk_pin.so`, 4 systemd user units, full XDG Desktop Portals, PAM/Polkit policies, silent `greetd` greeter configuration, 5 bespoke 4K **Arc Burst Eclipse** wallpapers, 21 scalable console ROM MIME SVG icons, and desktop entries.

---

## Option 1: Download a Bootable NeoDesk OS ISO (Silent UEFI + Legacy BIOS)

Both ISOs are QEMU-verified to boot silently (zero GRUB, zero kernel/VT text flash) through the animated **Arc Burst Eclipse** Sand Plymouth splash straight into the frosted-glass **Sand `neodesk-installer` GUI**, and produce the exact same complete NeoDesk OS installation:

| Edition | Size | Best For | Direct Download |
|---|---:|---|---|
| **Direct Online Live ISO** | **1.6 GiB** | Fast download directly from GitHub Releases (installs remaining gaming/console stack online) | [`neodesk-os-online-0.1.0-x86_64.iso`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.1.0/neodesk-os-online-0.1.0-x86_64.iso) |
| **Full Offline Live ISO** | **4.2 GiB** | Air-gapped / 100% offline installs (all kernels, GPU drivers, Steam, Wine & emulators preloaded) | [`neodesk-os-0.1.0-x86_64.iso`](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.1.0/neodesk-os-0.1.0-x86_64.iso) *(Cloudflare R2)* |

Verify your download against [`SHA512SUMS`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.1.0/SHA512SUMS):

```sh
sha512sum -c --ignore-missing SHA512SUMS
```

Or build your own signed repository and either ISO locally:

```sh
just repo
just iso-online   # <2.0 GiB Direct Online Live ISO
just iso          # 4.2 GiB Full Offline Live ISO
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

`install.sh` automatically compiles and installs all 20 native binaries (`CARGO_BUILD_JOBS=1` on low-RAM machines), installs all core Arch runtime & gaming packages (`wine`, `umu-launcher`, `innoextract`, `scx-scheds`, `gamescope`, `mangohud`, `qt6-wayland`, `plymouth`, `greetd`, networking, Bluetooth, audio, biometrics, sandboxing, screen recording), installs all 5 theme-matched Arc Burst Eclipse Plymouth themes and 15 bespoke Fluent app icons, registers ROM/Windows MIME icons & thumbnailers, configures silent `greetd` + `neodesk-comp --greeter --quiet`, and launches **First-Run Setup & Cross-OS Data Restore (`neodesk setup`)** automatically on your first login.

---

## Requirements

- **OS & Compositor:** Arch Linux (or NeoDesk OS ISO) running NeoDesk's native **`neodesk-comp`** Wayland compositor (Hyprland remains supported as an optional backend via `[compositor] backend = "auto"`)
- **Runtime Libraries (installed automatically by `PKGBUILD`):**
  `glib2`, `gtk4>=4.24`, `gtk4-layer-shell`, `cairo`, `libglvnd`, `libnm`, `libsecret`, `libwireplumber`, `graphene`, `gdk-pixbuf2`, `pango`, `fontconfig`, `freetype2`, `harfbuzz`, `pixman`, `sqlite`, `libsoup3`, `libseccomp`, `pam`, `noto-fonts-emoji`
- **Build Dependency:** `rust` (edition 2024, MSRV 1.99)
- **Recommended Optional Packages:**
  - `apfs-fuse` / `libfvde` (if restoring data from macOS APFS or FileVault 2 encrypted drives during onboarding or `neodesk setup --restore`; Windows BitLocker & Linux LUKS2 work out of the box via `cryptsetup`)
  - `retroarch` + console cores (for native 1-click Console ROM execution across 43 systems)
  - `gimp` ("Edit in GIMP" action in Image Viewer)

---

## Install from Source (Arch Package)

Building through `makepkg` compiles the entire 29-crate Rust workspace in release mode (`lto = "thin"`) and installs all 20 binaries, `pam_neodesk_pin.so`, systemd units, portal files, ROM MIME icons, desktop entries, PAM rules, and Polkit policies cleanly into pacman:

```sh
git clone https://github.com/RandyNorthrup/neodesk.git
cd neodesk
version=$(sed -n 's/^pkgver=//p' packaging/arch/PKGBUILD)
work=$(mktemp -d)
cp packaging/arch/PKGBUILD "$work/"
git archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk-$version.tar.gz" HEAD
(cd "$work" && CARGO_BUILD_JOBS=1 makepkg --syncdeps --install)
rm -rf "$work"
```

> **Tip:** On machines with 4+ cores you can omit `CARGO_BUILD_JOBS=1` for faster parallel compilation.

---

## Enable the Resident Services

NeoDesk ships four systemd user units:

| Service | Binary | Purpose |
|---|---|---|
| `neodesk-warm.service` | `neodesk-shell` | Resident desktop host (Dock, Launcher, Switcher, Settings, Task Manager, OSK, Emoji, Clipboard, Snap Zones, Notifications, Polkit Agent, Idle, Night Light, Screenshots, Wallpaper) |
| `neodesk-bar.service` | `neodesk-bar` | Native Top Bar with workspace thumbnails, StatusNotifierItem tray, and 6 Control Center flyouts |
| `neodesk-indexer.service` | `neodesk-indexer` | Live `inotify` + SQLite FTS5 file indexer |
| `neodesk-explorer.service` | `neodesk-explorer` | Resident dual-pane File Explorer, `FileManager1`, and XDG `FileChooser` portal |

Enable all four in your graphical user session:

```sh
systemctl --user enable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service
```

Verify the desktop host responds:

```sh
neodesk ping
neodesk config check
```

To enable the native Top Bar in `~/.config/neodesk/config.toml`, set:

```toml
[bar]
enabled = true
```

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

## Hyprland Keybindings

NeoDesk automatically manages its screenshot keys (`Alt+Shift+Super+3/4/5`, `Print`), workspace overview, and optional `Super` tap dock wake in `~/.config/neodesk/generated/hyprland-settings.lua`. Add your preferred core desktop shortcuts to `~/.config/hypr/hyprland.lua`:

```lua
-- Core Shell
hl.bind("SUPER + SPACE",       hl.dsp.exec_cmd("neodesk launcher"))
hl.bind("SUPER + A",           hl.dsp.exec_cmd("neodesk apps"))
hl.bind("SUPER + TAB",         hl.dsp.exec_cmd("neodesk overview"))
hl.bind("XF86LaunchA",         hl.dsp.exec_cmd("neodesk switcher"))      -- Mission Control (F3)
hl.bind("XF86PowerOff",        hl.dsp.exec_cmd("neodesk power-menu"))

-- Productivity & Input Overlays
hl.bind("SUPER + E",           hl.dsp.exec_cmd("neodesk explorer"))
hl.bind("SUPER + PERIOD",      hl.dsp.exec_cmd("neodesk emoji"))
hl.bind("SUPER + V",           hl.dsp.exec_cmd("neodesk clipboard"))
hl.bind("SUPER + CTRL + K",    hl.dsp.exec_cmd("neodesk keyboard"))
hl.bind("SUPER + SHIFT + C",   hl.dsp.exec_cmd("neodesk colour-picker"))
hl.bind("SUPER + Z",           hl.dsp.exec_cmd("neodesk snap"))
hl.bind("CTRL + SHIFT + ESC",  hl.dsp.exec_cmd("neodesk task-manager"))
hl.bind("SUPER + COMMA",       hl.dsp.exec_cmd("neodesk settings"))
```

### Top-Row Hardware Keys (OSD)

Bind media, brightness, and volume keys with `locked = true` so they continue working on the lock screen:

```lua
hl.bind("XF86AudioRaiseVolume",  hl.dsp.exec_cmd("neodesk osd volume-up"),        { locked = true, repeating = true })
hl.bind("XF86AudioLowerVolume",  hl.dsp.exec_cmd("neodesk osd volume-down"),      { locked = true, repeating = true })
hl.bind("XF86AudioMute",         hl.dsp.exec_cmd("neodesk osd mute"),             { locked = true })
hl.bind("XF86MonBrightnessUp",   hl.dsp.exec_cmd("neodesk osd brightness-up"),    { locked = true, repeating = true })
hl.bind("XF86MonBrightnessDown", hl.dsp.exec_cmd("neodesk osd brightness-down"),  { locked = true, repeating = true })
hl.bind("XF86KbdBrightnessUp",   hl.dsp.exec_cmd("neodesk osd kbd-up"),           { locked = true, repeating = true })
hl.bind("XF86KbdBrightnessDown", hl.dsp.exec_cmd("neodesk osd kbd-down"),         { locked = true, repeating = true })
hl.bind("XF86AudioPrev",         hl.dsp.exec_cmd("neodesk osd media-previous"),   { locked = true })
hl.bind("XF86AudioPlay",         hl.dsp.exec_cmd("neodesk osd media-play-pause"), { locked = true })
hl.bind("XF86AudioPause",        hl.dsp.exec_cmd("neodesk osd media-play-pause"), { locked = true })
hl.bind("XF86AudioNext",         hl.dsp.exec_cmd("neodesk osd media-next"),       { locked = true })
```

> For `XF86PowerOff` to reach Hyprland cleanly, set **Settings → Power → Power button → Do nothing** (`HandlePowerKey=ignore`).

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

The package installs `/usr/share/xdg-desktop-portal/portals/neodesk.portal` and its D-Bus activation file. To make GTK, Qt, Firefox, and Electron apps open NeoDesk's File Explorer for Open/Save dialogs, configure `~/.config/xdg-desktop-portal/hyprland-portals.conf`:

```ini
[preferred]
default=hyprland;gtk
org.freedesktop.impl.portal.FileChooser=neodesk
```

Then restart `xdg-desktop-portal`:

```sh
systemctl --user restart xdg-desktop-portal
```

---

## Default Apps & Native Utilities

All native apps register standard `.desktop` entries automatically:

- **File Explorer** (`neodesk explorer` / `org.neodesk.FileExplorer.desktop`)
- **Image Viewer** (`neodesk view` / `org.neodesk.ImageViewer.desktop`)
- **Settings** (`neodesk settings` / `neodesk-settings.desktop`)
- **Task Manager** (`neodesk task-manager` / `neodesk-task-manager.desktop`)
- **Notes** (`neodesk notes` / `org.neodesk.Notes.desktop`)
- **Calculator** (`neodesk calculator` / `org.neodesk.Calculator.desktop`)
- **App Store** (`neodesk store` / `org.neodesk.AppStore.desktop`)
- **First-Run Setup** (`neodesk setup` / `org.neodesk.Setup.desktop`)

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
