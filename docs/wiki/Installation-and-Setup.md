# Installation & Setup

NeoDesk runs on **Arch Linux** (and Arch-based distributions) using **Hyprland** on Wayland. Everything compiles from the 21-crate Rust workspace into a single pacman package (`neodesk`) with **zero Python runtime dependencies**.

---

## 1. Prerequisites

Ensure Hyprland is installed and running, along with the `rust` toolchain (`makedepends`) and optional desktop services you want NeoDesk to control:

```sh
sudo pacman -S --needed base-devel rust git hyprland \
  networkmanager bluez gnome-keyring pipewire wireplumber pipewire-pulse \
  power-profiles-daemon upower bubblewrap wl-clipboard grim wf-recorder ffmpeg \
  papirus-icon-theme noto-fonts-emoji
```

Optional extras:
- `fprintd` — fingerprint / Touch ID unlock in `neodesk-lock`
- `greetd` — native Wayland login screen via `neodesk-greeter`
- `gimp` — "Edit in GIMP" integration in Image Viewer

---

## 2. Build & Install the Arch Package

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

What the package installs:
- **13 native binaries** in `/usr/bin/` (`neodesk`, `neodesk-shell`, `neodesk-bar`, `neodesk-indexer`, `neodesk-explorer`, `neodesk-lock`, `neodesk-greeter`, `neodesk-view`, `neodesk-notes`, `neodesk-calculator`, `neodesk-store`, `neodesk-setup`) and `/usr/lib/neodesk/neodesk-helper`
- **4 systemd user units** in `/usr/lib/systemd/user/`
- **8 desktop entries** in `/usr/share/applications/`
- **XDG `FileChooser` portal** (`/usr/share/xdg-desktop-portal/portals/neodesk.portal`)
- **PAM & Polkit policies** (`/etc/pam.d/neodesk-lock`, `/usr/share/polkit-1/actions/org.neodesk.helper.policy`)
- **Greeter config** (`/etc/neodesk/greeter.toml` and `/usr/share/neodesk/greetd.toml`)

---

## 3. Enable Services & First-Run Setup

```sh
systemctl --user enable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service
```

Verify everything is online:

```sh
neodesk ping
neodesk config check
```

Launch the guided **First-Run Setup Wizard** to pick your theme, wallpaper, Wi-Fi, and input preferences:

```sh
neodesk setup
```

To enable NeoDesk's native Top Bar, ensure `~/.config/neodesk/config.toml` has:

```toml
[bar]
enabled = true
```

---

## 4. Configure XDG FileChooser Portal

Create `~/.config/xdg-desktop-portal/hyprland-portals.conf`:

```ini
[preferred]
default=hyprland;gtk
org.freedesktop.impl.portal.FileChooser=neodesk
```

Restart the portal daemon:

```sh
systemctl --user restart xdg-desktop-portal
```

---

## 5. Enable Native Wayland Login Greeter (`greetd`)

```sh
sudo pacman -S greetd
sudo cp /usr/share/neodesk/greetd.toml /etc/greetd/config.toml
sudo systemctl disable sddm 2>/dev/null || true
sudo systemctl enable greetd.service
```

Edit `/etc/neodesk/greeter.toml` to choose your theme (`rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand`), wallpaper, default session, and 12h/24h clock.

---

## 6. Clean Uninstall

```sh
neodesk theme restore
systemctl --user disable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service
sudo pacman -Rns neodesk
```
